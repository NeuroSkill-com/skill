// SPDX-License-Identifier: GPL-3.0-only
//! One table: its rows as Arrow record batches (chunks), and an index per
//! unique key from the encoded key to the row's position.
//!
//! A row's *position* is its index over all chunks in order. Writes change
//! only what they touch: an UPDATE rewrites the chunks holding its rows and
//! re-indexes only keys that changed; a DELETE filters those chunks and
//! shifts later positions in the indexes; an append adds a chunk. Small
//! appended chunks are merged into chunks of up to [`CHUNK_ROWS`] rows.

use std::collections::HashMap;
use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, BooleanArray, RecordBatch};
use datafusion::arrow::compute::{concat_batches, filter_record_batch, interleave};
use datafusion::arrow::row::{RowConverter, SortField};

use super::arrow;
use super::catalog::TableDef;
use super::storage::Op;
use crate::Error;

/// Rows per merged chunk.
pub const CHUNK_ROWS: usize = 64 * 1024;
/// Appended chunks are merged once a table has this many.
const MAX_CHUNKS: usize = 64;

/// Encoded key → row position.
pub type KeyIndex = HashMap<Box<[u8]>, u32>;

#[derive(Clone, Debug)]
pub struct Table {
    pub def: TableDef,
    pub batches: Vec<RecordBatch>,
    /// One per `def.uniques` entry.
    keys: Vec<Arc<KeyIndex>>,
}

impl Table {
    pub fn new(def: TableDef) -> Table {
        let keys = def.uniques.iter().map(|_| Arc::default()).collect();
        Table {
            def,
            batches: Vec::new(),
            keys,
        }
    }

    /// A table holding `batches` (from a checkpoint), indexed.
    pub fn with_batches(def: TableDef, batches: Vec<RecordBatch>) -> Result<Table, Error> {
        let mut t = Table::new(def);
        t.batches = batches;
        t.rebuild_keys()?;
        Ok(t)
    }

    pub fn num_rows(&self) -> usize {
        self.batches.iter().map(RecordBatch::num_rows).sum()
    }

    /// All rows as one batch (checkpoints, ALTER).
    pub fn data(&self) -> Result<RecordBatch, Error> {
        match self.batches.as_slice() {
            [one] => Ok(one.clone()),
            _ => concat_batches(&self.def.schema(), &self.batches).map_err(arrow),
        }
    }

    /// `(chunk, row)` of each position, in the order given.
    fn locate(&self, positions: &[u32]) -> Vec<(usize, usize)> {
        let starts: Vec<usize> = self
            .batches
            .iter()
            .scan(0usize, |acc, b| {
                let s = *acc;
                *acc += b.num_rows();
                Some(s)
            })
            .collect();
        positions
            .iter()
            .map(|&p| {
                let p = p as usize;
                let chunk = starts.partition_point(|&s| s <= p).saturating_sub(1);
                (chunk, p - starts[chunk])
            })
            .collect()
    }

    /// The rows at `positions`, in that order.
    pub fn rows(&self, positions: &[u32]) -> Result<RecordBatch, Error> {
        let schema = self.def.schema();
        if positions.is_empty() || self.batches.is_empty() {
            return Ok(RecordBatch::new_empty(schema));
        }
        let idx = self.locate(positions);
        let columns = (0..schema.fields().len())
            .map(|c| {
                let arrays: Vec<&dyn datafusion::arrow::array::Array> =
                    self.batches.iter().map(|b| b.column(c).as_ref()).collect();
                interleave(&arrays, &idx).map_err(arrow)
            })
            .collect::<Result<Vec<_>, _>>()?;
        RecordBatch::try_new(schema, columns).map_err(arrow)
    }

    /// Encoded key of each row of `batch` for unique key `u` (`None` where a
    /// key column is NULL: NULLs never conflict).
    pub fn row_keys(&self, u: usize, batch: &RecordBatch) -> Result<Vec<Option<Box<[u8]>>>, Error> {
        let cols: Vec<usize> = (self.def.uniques[u].columns.iter())
            .filter_map(|c| self.def.column_index(c))
            .collect();
        let arrays: Vec<ArrayRef> = cols.iter().map(|&c| batch.column(c).clone()).collect();
        let fields = arrays.iter().map(|a| SortField::new(a.data_type().clone())).collect();
        let conv = RowConverter::new(fields).map_err(arrow)?;
        let rows = conv.convert_columns(&arrays).map_err(arrow)?;
        Ok((0..batch.num_rows())
            .map(|i| {
                if arrays.iter().any(|a| a.is_null(i)) {
                    None
                } else {
                    Some(Box::from(rows.row(i).as_ref()))
                }
            })
            .collect())
    }

    /// Position of the row whose unique key `u` is `key`.
    pub fn lookup(&self, u: usize, key: &[u8]) -> Option<u32> {
        self.keys.get(u).and_then(|k| k.get(key)).copied()
    }

    /// Whether unique key `u` holds `key`.
    pub fn has_key(&self, u: usize, key: &[u8]) -> bool {
        self.keys.get(u).is_some_and(|k| k.contains_key(key))
    }

    /// Rebuild every index from the data; fails on a duplicate.
    pub fn rebuild_keys(&mut self) -> Result<(), Error> {
        let mut keys = Vec::with_capacity(self.def.uniques.len());
        for u in 0..self.def.uniques.len() {
            let mut index = KeyIndex::with_capacity(self.num_rows());
            let mut pos = 0u32;
            for b in &self.batches {
                for k in self.row_keys(u, b)? {
                    if let Some(k) = k {
                        if index.insert(k, pos).is_some() {
                            return Err(self.duplicate(u));
                        }
                    }
                    pos += 1;
                }
            }
            keys.push(Arc::new(index));
        }
        self.keys = keys;
        Ok(())
    }

    pub fn duplicate(&self, u: usize) -> Error {
        let def = &self.def.uniques[u];
        let kind = if def.primary { "primary key" } else { "unique" };
        Error::Sql(format!(
            "Constraint Error: Duplicate key in \"{}\" ({}) violates {kind} constraint",
            self.def.name,
            def.columns.join(", ")
        ))
    }

    /// Check that overwriting the rows at `rows` (ascending) with `with`
    /// keeps every unique key unique — without changing anything.
    pub fn validate_update(&self, rows: &[u32], with: &RecordBatch) -> Result<(), Error> {
        if self.def.uniques.is_empty() {
            return Ok(());
        }
        let old = self.rows(rows)?;
        for u in 0..self.def.uniques.len() {
            let (before, after) = (self.row_keys(u, &old)?, self.row_keys(u, with)?);
            if before == after {
                continue;
            }
            let mut seen = std::collections::HashSet::new();
            for (k, &pos) in after.iter().zip(rows) {
                let Some(k) = k else { continue };
                if !seen.insert(k) {
                    return Err(self.duplicate(u));
                }
                // Taken by a row this update leaves alone.
                if let Some(owner) = self.lookup(u, k) {
                    if owner != pos && rows.binary_search(&owner).is_err() {
                        return Err(self.duplicate(u));
                    }
                }
            }
        }
        Ok(())
    }

    /// Merge runs of small chunks into chunks of up to [`CHUNK_ROWS`] rows.
    fn merge_chunks(&mut self) -> Result<(), Error> {
        let schema = self.def.schema();
        let mut out: Vec<RecordBatch> = Vec::new();
        let mut run: Vec<RecordBatch> = Vec::new();
        let mut run_rows = 0usize;
        for b in std::mem::take(&mut self.batches) {
            if run_rows + b.num_rows() > CHUNK_ROWS && !run.is_empty() {
                out.push(concat_batches(&schema, &run).map_err(arrow)?);
                run.clear();
                run_rows = 0;
            }
            run_rows += b.num_rows();
            run.push(b);
        }
        if !run.is_empty() {
            out.push(concat_batches(&schema, &run).map_err(arrow)?);
        }
        self.batches = out;
        Ok(())
    }

    pub fn apply(&mut self, op: &Op) -> Result<(), Error> {
        match op {
            Op::Append { batch, .. } => {
                let start = self.num_rows() as u32;
                for u in 0..self.def.uniques.len() {
                    let ks = self.row_keys(u, batch)?;
                    let index = Arc::make_mut(&mut self.keys[u]);
                    for (i, k) in ks.into_iter().enumerate() {
                        if let Some(k) = k {
                            index.insert(k, start + i as u32);
                        }
                    }
                }
                if batch.num_rows() > 0 {
                    self.batches.push(batch.clone());
                }
                if self.batches.len() > MAX_CHUNKS {
                    self.merge_chunks()?;
                }
            }
            Op::Delete { rows, .. } => self.delete(rows)?,
            Op::Update { rows, batch, .. } => self.update(rows, batch)?,
            Op::Replace { batch, .. } => {
                self.batches = vec![batch.clone()];
                if batch.num_rows() > CHUNK_ROWS {
                    self.merge_chunks()?;
                }
                self.rebuild_keys()?;
            }
            Op::SetDef(_) | Op::DropTable(_) | Op::SeqCreate { .. } | Op::SeqDrop(_) => {}
        }
        Ok(())
    }

    /// Group ascending positions by chunk: `chunk → [(position, row)]`.
    fn by_chunk(&self, rows: &[u32]) -> Vec<(usize, Vec<(usize, usize)>)> {
        let mut out: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        for (i, (chunk, row)) in self.locate(rows).into_iter().enumerate() {
            match out.last_mut() {
                Some((c, v)) if *c == chunk => v.push((i, row)),
                _ => out.push((chunk, vec![(i, row)])),
            }
        }
        out
    }

    fn delete(&mut self, rows: &[u32]) -> Result<(), Error> {
        if rows.is_empty() {
            return Ok(());
        }
        // Keys of the rows going away, then the chunks without them.
        let gone = self.rows(rows)?;
        let gone_keys: Vec<Vec<Option<Box<[u8]>>>> = (0..self.def.uniques.len())
            .map(|u| self.row_keys(u, &gone))
            .collect::<Result<_, _>>()?;
        for (chunk, hits) in self.by_chunk(rows) {
            let b = &self.batches[chunk];
            let mut keep = vec![true; b.num_rows()];
            for (_, r) in hits {
                keep[r] = false;
            }
            self.batches[chunk] = filter_record_batch(b, &BooleanArray::from(keep)).map_err(arrow)?;
        }
        self.batches.retain(|b| b.num_rows() > 0);
        // Indexes: drop the deleted keys, shift later positions down.
        for (u, ks) in gone_keys.into_iter().enumerate() {
            let index = Arc::make_mut(&mut self.keys[u]);
            for k in ks.into_iter().flatten() {
                index.remove(&k);
            }
            for pos in index.values_mut() {
                let below = rows.partition_point(|&r| r < *pos) as u32;
                *pos -= below;
            }
        }
        Ok(())
    }

    fn update(&mut self, rows: &[u32], with: &RecordBatch) -> Result<(), Error> {
        if rows.is_empty() {
            return Ok(());
        }
        let old = self.rows(rows)?;
        for (chunk, hits) in self.by_chunk(rows) {
            let b = &self.batches[chunk];
            let mut idx: Vec<(usize, usize)> = (0..b.num_rows()).map(|i| (0, i)).collect();
            for (j, r) in hits {
                idx[r] = (1, j);
            }
            let columns = (0..b.num_columns())
                .map(|c| interleave(&[b.column(c).as_ref(), with.column(c).as_ref()], &idx).map_err(arrow))
                .collect::<Result<Vec<_>, _>>()?;
            self.batches[chunk] = RecordBatch::try_new(b.schema(), columns).map_err(arrow)?;
        }
        // Re-index only keys that changed (same positions).
        for u in 0..self.def.uniques.len() {
            let (before, after) = (self.row_keys(u, &old)?, self.row_keys(u, with)?);
            if before == after {
                continue;
            }
            let index = Arc::make_mut(&mut self.keys[u]);
            for k in before.iter().flatten() {
                index.remove(k);
            }
            for (k, &pos) in after.into_iter().zip(rows) {
                if let Some(k) = k {
                    index.insert(k, pos);
                }
            }
        }
        Ok(())
    }
}

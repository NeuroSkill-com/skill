// SPDX-License-Identifier: GPL-3.0-only
//! One table: its rows as Arrow record batches (chunks), and per unique key
//! one index per chunk from the encoded key to the row within that chunk.
//!
//! A row's *position* is its index over all chunks in order. Writes change
//! only what they touch, and indexes are per chunk so a write copies (when
//! an older snapshot still shares them) and adjusts only the indexes of the
//! chunks it touches: an UPDATE rewrites those chunks and re-indexes only
//! keys that changed; a DELETE filters them; an append adds a chunk. Small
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
pub const CHUNK_ROWS: usize = 8 * 1024;
/// Appended chunks are merged once a table has this many.
const MAX_CHUNKS: usize = 64;

/// Encoded key → row within its chunk.
pub type KeyIndex = HashMap<Box<[u8]>, u32>;

#[derive(Clone, Debug)]
pub struct Table {
    pub def: TableDef,
    pub batches: Vec<RecordBatch>,
    /// `keys[u][chunk]`: one per `def.uniques` entry, per chunk.
    keys: Vec<Vec<Arc<KeyIndex>>>,
}

impl Table {
    pub fn new(def: TableDef) -> Table {
        let keys = def.uniques.iter().map(|_| Vec::new()).collect();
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

    /// Position of each chunk's first row.
    fn starts(&self) -> Vec<usize> {
        self.batches
            .iter()
            .scan(0usize, |acc, b| {
                let s = *acc;
                *acc += b.num_rows();
                Some(s)
            })
            .collect()
    }

    /// `(chunk, row)` of each position, in the order given.
    fn locate(&self, positions: &[u32]) -> Vec<(usize, usize)> {
        let starts = self.starts();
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
        let mut start = 0usize;
        for (index, b) in self.keys.get(u)?.iter().zip(&self.batches) {
            if let Some(&r) = index.get(key) {
                return Some((start + r as usize) as u32);
            }
            start += b.num_rows();
        }
        None
    }

    /// Whether unique key `u` holds `key`.
    pub fn has_key(&self, u: usize, key: &[u8]) -> bool {
        self.keys
            .get(u)
            .is_some_and(|k| k.iter().any(|index| index.contains_key(key)))
    }

    /// The index of unique key `u` over one chunk.
    fn chunk_index(&self, u: usize, batch: &RecordBatch) -> Result<KeyIndex, Error> {
        let mut index = KeyIndex::with_capacity(batch.num_rows());
        for (r, k) in self.row_keys(u, batch)?.into_iter().enumerate() {
            if let Some(k) = k {
                if index.insert(k, r as u32).is_some() {
                    return Err(self.duplicate(u));
                }
            }
        }
        Ok(index)
    }

    /// Rebuild every index from the data; fails on a duplicate.
    pub fn rebuild_keys(&mut self) -> Result<(), Error> {
        let mut keys = Vec::with_capacity(self.def.uniques.len());
        for u in 0..self.def.uniques.len() {
            let chunks = self
                .batches
                .iter()
                .map(|b| self.chunk_index(u, b).map(Arc::new))
                .collect::<Result<Vec<_>, _>>()?;
            if chunks.len() > 1 {
                let mut seen = std::collections::HashSet::with_capacity(self.num_rows());
                for k in chunks.iter().flat_map(|c| c.keys()) {
                    if !seen.insert(k) {
                        return Err(self.duplicate(u));
                    }
                }
            }
            keys.push(chunks);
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

    /// Merge runs of small chunks into chunks of up to [`CHUNK_ROWS`] rows
    /// (a chunk already that large stays as it is, index and all).
    fn merge_chunks(&mut self) -> Result<(), Error> {
        let schema = self.def.schema();
        // Runs of consecutive chunk numbers that fit together.
        let mut runs: Vec<Vec<usize>> = Vec::new();
        let mut run_rows = 0usize;
        for (i, b) in self.batches.iter().enumerate() {
            match runs.last_mut() {
                Some(run) if run_rows + b.num_rows() <= CHUNK_ROWS => run.push(i),
                _ => {
                    runs.push(vec![i]);
                    run_rows = 0;
                }
            }
            run_rows += b.num_rows();
        }
        let mut batches = Vec::with_capacity(runs.len());
        let mut keys: Vec<Vec<Arc<KeyIndex>>> = vec![Vec::with_capacity(runs.len()); self.def.uniques.len()];
        for run in &runs {
            if let [one] = run.as_slice() {
                batches.push(self.batches[*one].clone());
                for (u, k) in keys.iter_mut().enumerate() {
                    k.push(self.keys[u][*one].clone());
                }
                continue;
            }
            let parts: Vec<RecordBatch> = run.iter().map(|&i| self.batches[i].clone()).collect();
            batches.push(concat_batches(&schema, &parts).map_err(arrow)?);
            for (u, k) in keys.iter_mut().enumerate() {
                let mut index = KeyIndex::with_capacity(parts.iter().map(RecordBatch::num_rows).sum());
                let mut offset = 0u32;
                for &i in run {
                    index.extend(self.keys[u][i].iter().map(|(key, &r)| (key.clone(), offset + r)));
                    offset += self.batches[i].num_rows() as u32;
                }
                k.push(Arc::new(index));
            }
        }
        self.batches = batches;
        self.keys = keys;
        Ok(())
    }

    pub fn apply(&mut self, op: &Op) -> Result<(), Error> {
        match op {
            Op::Append { batch, .. } => {
                if batch.num_rows() > 0 {
                    for u in 0..self.def.uniques.len() {
                        let index = self.chunk_index(u, batch)?;
                        self.keys[u].push(Arc::new(index));
                    }
                    self.batches.push(batch.clone());
                }
                if self.batches.len() > MAX_CHUNKS {
                    self.merge_chunks()?;
                }
            }
            Op::Delete { rows, .. } => self.delete(rows)?,
            Op::Update { rows, batch, .. } => self.update(rows, batch)?,
            Op::Replace { batch, .. } => {
                self.batches = (0..batch.num_rows())
                    .step_by(CHUNK_ROWS)
                    .map(|at| batch.slice(at, CHUNK_ROWS.min(batch.num_rows() - at)))
                    .collect();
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
        for (chunk, hits) in self.by_chunk(rows) {
            let b = &self.batches[chunk];
            let mut keep = vec![true; b.num_rows()];
            for &(_, r) in &hits {
                keep[r] = false;
            }
            let gone: Vec<u32> = hits.iter().map(|&(_, r)| r as u32).collect();
            let kept = filter_record_batch(b, &BooleanArray::from(keep)).map_err(arrow)?;
            // This chunk's indexes: drop the deleted rows' keys, shift the
            // rows after them down.
            for u in 0..self.def.uniques.len() {
                let index = Arc::make_mut(&mut self.keys[u][chunk]);
                index.retain(|_, r| gone.binary_search(r).is_err());
                for r in index.values_mut() {
                    *r -= gone.partition_point(|&g| g < *r) as u32;
                }
            }
            self.batches[chunk] = kept;
        }
        // Drop emptied chunks with their indexes.
        let empty: Vec<bool> = self.batches.iter().map(|b| b.num_rows() == 0).collect();
        if empty.iter().any(|&e| e) {
            for k in &mut self.keys {
                let mut i = 0;
                k.retain(|_| {
                    i += 1;
                    !empty[i - 1]
                });
            }
            self.batches.retain(|b| b.num_rows() > 0);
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
        // Re-index only keys that changed (rows keep their places).
        let at = self.locate(rows);
        for u in 0..self.def.uniques.len() {
            let (before, after) = (self.row_keys(u, &old)?, self.row_keys(u, with)?);
            if before == after {
                continue;
            }
            for (k, &(chunk, _)) in before.iter().zip(&at) {
                if let Some(k) = k {
                    Arc::make_mut(&mut self.keys[u][chunk]).remove(k);
                }
            }
            for (k, &(chunk, r)) in after.into_iter().zip(&at) {
                if let Some(k) = k {
                    Arc::make_mut(&mut self.keys[u][chunk]).insert(k, r as u32);
                }
            }
        }
        Ok(())
    }
}

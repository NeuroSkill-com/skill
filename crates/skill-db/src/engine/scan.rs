// SPDX-License-Identifier: GPL-3.0-only
//! A table snapshot as DataFusion sees it. Besides a plain scan it answers
//! `<unique column> = <literal>` from the table's key index — the row (or
//! none) without reading the rest — so point lookups, and UPDATE/DELETE by
//! id, cost the same on 100 rows as on 100 000. With `rowid`, every row
//! carries its position in a hidden [`ROWID`](super::ROWID) column.

use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::array::{ArrayRef, RecordBatch, UInt64Array};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::row::{RowConverter, SortField};
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{Result, ScalarValue};
use datafusion::datasource::memory::MemorySourceConfig;
use datafusion::logical_expr::{BinaryExpr, Expr, Operator, TableProviderFilterPushDown, TableType};
use datafusion::physical_plan::ExecutionPlan;

use super::{Table, ROWID};

#[derive(Debug)]
pub struct SnapTable {
    table: Arc<Table>,
    schema: SchemaRef,
    rowid: bool,
}

impl SnapTable {
    pub fn new(table: Arc<Table>, rowid: bool) -> SnapTable {
        let base = table.def.schema();
        let schema = if rowid {
            let mut fields: Vec<Field> = base.fields().iter().map(|f| f.as_ref().clone()).collect();
            fields.push(Field::new(ROWID, DataType::UInt64, false));
            Arc::new(Schema::new(fields))
        } else {
            base
        };
        SnapTable { table, schema, rowid }
    }

    /// `(unique key, literal)` when `filter` is `column = literal` on a
    /// single-column unique key.
    fn key_filter(&self, filter: &Expr) -> Option<(usize, ScalarValue)> {
        let Expr::BinaryExpr(BinaryExpr {
            left,
            op: Operator::Eq,
            right,
        }) = filter
        else {
            return None;
        };
        let (col, lit) = match (left.as_ref(), right.as_ref()) {
            (Expr::Column(c), Expr::Literal(v, _)) | (Expr::Literal(v, _), Expr::Column(c)) => (c, v),
            _ => return None,
        };
        let def = &self.table.def;
        let u = def
            .uniques
            .iter()
            .position(|u| u.columns.len() == 1 && u.columns[0].eq_ignore_ascii_case(&col.name))?;
        Some((u, lit.clone()))
    }

    /// Positions of the rows the key filters select (`None`: no key filter).
    fn lookup(&self, filters: &[Expr]) -> Option<Vec<u32>> {
        let (u, value) = filters.iter().find_map(|f| self.key_filter(f))?;
        let def = &self.table.def;
        let c = def.column_index(&def.uniques[u].columns[0])?;
        let ty = def.columns[c].data_type();
        if value.is_null() {
            return Some(Vec::new()); // `= NULL` matches nothing
        }
        // A literal that does not fit the column type: fall back to a scan.
        let value = value.cast_to(&ty).ok()?;
        let array: ArrayRef = value.to_array_of_size(1).ok()?;
        let conv = RowConverter::new(vec![SortField::new(ty)]).ok()?;
        let rows = conv.convert_columns(&[array]).ok()?;
        Some(self.table.lookup(u, rows.row(0).as_ref()).into_iter().collect())
    }

    /// `batches` with the [`ROWID`] column added, positions from `first`
    /// (or exactly `positions` when given).
    fn with_rowid(&self, batches: Vec<RecordBatch>, positions: Option<&[u32]>) -> Result<Vec<RecordBatch>> {
        let mut offset = 0u64;
        batches
            .into_iter()
            .map(|b| {
                let n = b.num_rows() as u64;
                let ids: UInt64Array = match positions {
                    Some(p) => p.iter().map(|&x| u64::from(x)).collect(),
                    None => UInt64Array::from_iter_values(offset..offset + n),
                };
                offset += n;
                let mut cols = b.columns().to_vec();
                cols.push(Arc::new(ids));
                Ok(RecordBatch::try_new(self.schema.clone(), cols)?)
            })
            .collect()
    }
}

#[async_trait]
impl TableProvider for SnapTable {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    fn supports_filters_pushdown(&self, filters: &[&Expr]) -> Result<Vec<TableProviderFilterPushDown>> {
        // Inexact: DataFusion still applies the filter to what comes back.
        Ok(filters
            .iter()
            .map(|f| {
                if self.key_filter(f).is_some() {
                    TableProviderFilterPushDown::Inexact
                } else {
                    TableProviderFilterPushDown::Unsupported
                }
            })
            .collect())
    }

    async fn scan(
        &self,
        _state: &dyn Session,
        projection: Option<&[usize]>,
        filters: &[Expr],
        _limit: Option<usize>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let (batches, positions) = match self.lookup(filters) {
            Some(positions) => {
                let rows = self
                    .table
                    .rows(&positions)
                    .map_err(|e| datafusion::error::DataFusionError::External(Box::new(e)))?;
                (vec![rows], Some(positions))
            }
            None => (self.table.batches.clone(), None),
        };
        let batches = if self.rowid {
            self.with_rowid(batches, positions.as_deref())?
        } else {
            batches
        };
        let exec =
            MemorySourceConfig::try_new_exec(&[batches], self.schema.clone(), projection.map(<[usize]>::to_vec))?;
        Ok(exec)
    }
}

// ── The catalog every query plans against ────────────────────────────────────
//
// Building a DataFusion session per query re-registers every built-in
// function (~100 µs). Instead one session state per database is cloned (an
// Arc), and its single catalog `memory.main` resolves table names from the
// query being planned: a frame set on the planning thread for the duration
// (`Frame::enter`). Each table resolved holds its snapshot, so execution —
// wherever DataFusion polls it — does not depend on the frame.

use std::cell::RefCell;
use std::collections::BTreeMap;

use datafusion::catalog::{CatalogProvider, CatalogProviderList, SchemaProvider};
use datafusion::error::DataFusionError;

/// What one query sees: its snapshot's tables, which of them shows the
/// hidden row-position column, and tables registered for it alone.
#[derive(Clone, Default)]
pub struct Frame {
    pub tables: BTreeMap<String, Arc<Table>>,
    pub rowid: Option<String>,
    pub extra: BTreeMap<String, Arc<dyn TableProvider>>,
}

thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
}

/// Restores the previous frame when dropped.
pub struct Entered(Option<Frame>);

impl Drop for Entered {
    fn drop(&mut self) {
        let prev = self.0.take();
        FRAME.with(|f| *f.borrow_mut() = prev);
    }
}

impl Frame {
    /// Make this the frame of queries planned on this thread until the guard drops.
    pub fn enter(&self) -> Entered {
        Entered(FRAME.with(|f| f.borrow_mut().replace(self.clone())))
    }

    fn resolve(&self, name: &str) -> Option<Arc<dyn TableProvider>> {
        /// The key `name` names: exactly, else ignoring case (unquoted SQL).
        fn find<V>(m: &BTreeMap<String, V>, name: &str) -> Option<String> {
            m.keys()
                .find(|k| k.as_str() == name)
                .or_else(|| m.keys().find(|k| k.eq_ignore_ascii_case(name)))
                .cloned()
        }
        if let Some(k) = find(&self.extra, name) {
            return self.extra.get(&k).cloned();
        }
        let k = find(&self.tables, name)?;
        let rowid = self.rowid.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(&k));
        Some(Arc::new(SnapTable::new(self.tables[&k].clone(), rowid)))
    }

    fn names(&self) -> Vec<String> {
        self.tables.keys().chain(self.extra.keys()).cloned().collect()
    }
}

fn current<T>(f: impl FnOnce(&Frame) -> T) -> Option<T> {
    FRAME.with(|frame| frame.borrow().as_ref().map(f))
}

#[derive(Debug)]
pub struct SnapCatalogList;
#[derive(Debug)]
struct SnapCatalog;
#[derive(Debug)]
struct SnapSchema;

impl CatalogProviderList for SnapCatalogList {
    fn register_catalog(&self, _name: String, _catalog: Arc<dyn CatalogProvider>) -> Option<Arc<dyn CatalogProvider>> {
        None
    }
    fn catalog_names(&self) -> Vec<String> {
        vec!["memory".into()]
    }
    fn catalog(&self, name: &str) -> Option<Arc<dyn CatalogProvider>> {
        (name == "memory").then(|| Arc::new(SnapCatalog) as Arc<dyn CatalogProvider>)
    }
}

impl CatalogProvider for SnapCatalog {
    fn schema_names(&self) -> Vec<String> {
        vec!["main".into()]
    }
    fn schema(&self, name: &str) -> Option<Arc<dyn SchemaProvider>> {
        (name == "main").then(|| Arc::new(SnapSchema) as Arc<dyn SchemaProvider>)
    }
}

#[async_trait]
impl SchemaProvider for SnapSchema {
    fn table_names(&self) -> Vec<String> {
        current(Frame::names).unwrap_or_default()
    }
    async fn table(&self, name: &str) -> Result<Option<Arc<dyn TableProvider>>, DataFusionError> {
        Ok(current(|f| f.resolve(name)).flatten())
    }
    fn table_exist(&self, name: &str) -> bool {
        current(|f| f.resolve(name).is_some()).unwrap_or(false)
    }
}

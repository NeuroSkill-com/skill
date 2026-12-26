// SPDX-License-Identifier: GPL-3.0-only
//! The connection API the stores use — shaped like duckdb-rs (`execute`,
//! `query_row`, `prepare(…).query_map`, `params!`, `Row::get`), so store code
//! did not have to change with the engine.

use std::sync::{Arc, Mutex};

use datafusion::arrow::array::RecordBatch;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::common::ScalarValue;
use datafusion::sql::sqlparser::ast;

use crate::engine::{self, sql, Database, Output, Tx};
use crate::value::{FromSql, ToSql, Value};

/// Errors from the database.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// `query_row` found no row.
    QueryReturnedNoRows,
    /// SQL error: parse, bind, catalog, constraint, execution.
    Sql(String),
    /// Reading or writing the database files.
    Io(String),
    InvalidColumnIndex(usize),
    InvalidColumnName(String),
    /// A value could not be converted to the requested Rust type.
    InvalidType(String),
    IntegralValueOutOfRange(i128),
    /// (expected, given)
    InvalidParameterCount(usize, usize),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::QueryReturnedNoRows => write!(f, "Query returned no rows"),
            Error::Sql(m) => write!(f, "{m}"),
            Error::Io(m) => write!(f, "IO Error: {m}"),
            Error::InvalidColumnIndex(i) => write!(f, "Invalid column index: {i}"),
            Error::InvalidColumnName(n) => write!(f, "Invalid column name: {n}"),
            Error::InvalidType(m) => write!(f, "Invalid column type: {m}"),
            Error::IntegralValueOutOfRange(v) => write!(f, "Integer {v} out of range"),
            Error::InvalidParameterCount(want, got) => {
                write!(f, "Invalid parameter count: parameter {want} requested, {got} given")
            }
        }
    }
}

impl std::error::Error for Error {}

/// `Result` over [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// `.optional()` on a `query_row` result: no row → `Ok(None)`.
pub trait OptionalExt<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExt<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

// ── Parameters ───────────────────────────────────────────────────────────────

/// Something that supplies statement parameters.
pub trait Params {
    fn values(&self) -> Vec<Value>;
}

impl Params for [&(dyn ToSql + Send + Sync); 0] {
    fn values(&self) -> Vec<Value> {
        Vec::new()
    }
}

impl Params for &[&dyn ToSql] {
    fn values(&self) -> Vec<Value> {
        self.iter().map(|p| p.to_sql()).collect()
    }
}

impl Params for &[&(dyn ToSql + Send + Sync)] {
    fn values(&self) -> Vec<Value> {
        self.iter().map(|p| p.to_sql()).collect()
    }
}

impl Params for &[Value] {
    fn values(&self) -> Vec<Value> {
        self.to_vec()
    }
}

impl Params for Vec<Value> {
    fn values(&self) -> Vec<Value> {
        self.clone()
    }
}

impl Params for &Vec<Value> {
    fn values(&self) -> Vec<Value> {
        (*self).clone()
    }
}

macro_rules! array_params {
    ($($n:literal)*) => {$(
        impl<T: ToSql> Params for [T; $n] {
            fn values(&self) -> Vec<Value> {
                self.iter().map(ToSql::to_sql).collect()
            }
        }
        impl<T: ToSql + ?Sized> Params for &[&T; $n] {
            fn values(&self) -> Vec<Value> {
                self.iter().map(|p| p.to_sql()).collect()
            }
        }
    )*};
}
array_params!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);

/// Parameters from an iterator ([`params_from_iter`]).
pub struct ParamsFromIter<I>(I);

impl<I> Params for ParamsFromIter<I>
where
    I: IntoIterator + Clone,
    I::Item: ToSql,
{
    fn values(&self) -> Vec<Value> {
        self.0.clone().into_iter().map(|p| p.to_sql()).collect()
    }
}

/// Bind an iterator of values as the statement's parameters.
pub fn params_from_iter<I>(iter: I) -> ParamsFromIter<I>
where
    I: IntoIterator + Clone,
    I::Item: ToSql,
{
    ParamsFromIter(iter)
}

/// `params![a, b, …]` — a parameter list of mixed types.
#[macro_export]
macro_rules! params {
    () => {
        &[] as &[&dyn $crate::ToSql]
    };
    ($($param:expr),+ $(,)?) => {
        &[$(&$param as &dyn $crate::ToSql),+] as &[&dyn $crate::ToSql]
    };
}

fn scalars(params: &impl Params) -> Vec<ScalarValue> {
    params.values().iter().map(Value::to_scalar).collect()
}

// ── Connection ───────────────────────────────────────────────────────────────

/// A connection: shares its database with every other connection to it, and
/// has its own transaction state.
pub struct Connection {
    db: Arc<Database>,
    id: u64,
    tx: Mutex<Option<Tx>>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection").field("id", &self.id).finish()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut tx = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.db.rollback(self.id, &mut tx);
    }
}

impl Connection {
    pub(crate) fn new(db: Arc<Database>) -> Connection {
        Connection {
            db,
            id: engine::next_conn_id(),
            tx: Mutex::new(None),
        }
    }

    /// An isolated in-memory database.
    pub fn open_in_memory() -> Result<Connection> {
        Ok(Connection::new(Arc::new(Database::in_memory())))
    }

    /// Another connection to the same database (independent transactions).
    pub fn try_clone(&self) -> Result<Connection> {
        Ok(Connection::new(self.db.clone()))
    }

    pub(crate) fn database(&self) -> &Arc<Database> {
        &self.db
    }

    /// The engine instance behind this connection (examples/profile.rs).
    #[doc(hidden)]
    pub fn database_for_profiling(&self) -> Arc<Database> {
        self.db.clone()
    }

    fn run_sql(&self, sql_text: &str, params: &[ScalarValue]) -> Result<Output> {
        if let Some(special) = sql::special(sql_text) {
            if matches!(special, sql::Special::Checkpoint) {
                self.db.checkpoint()?;
            }
            return Ok(Output::empty());
        }
        let stmts = self.db.parse(sql_text)?;
        let mut tx = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut last = Output::empty();
        for stmt in stmts.iter() {
            last = self.db.run(self.id, &mut tx, stmt, params)?;
        }
        Ok(last)
    }

    /// Run one statement; the number of rows it changed.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        self.run_sql(sql, &scalars(&params)).map(|o| o.changes)
    }

    /// Run several `;`-separated statements without parameters.
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        self.run_sql(sql, &[]).map(|_| ())
    }

    /// The first row of a query, mapped by `f`; [`Error::QueryReturnedNoRows`]
    /// if there is none.
    pub fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let out = self.run_sql(sql, &scalars(&params))?;
        first_row(&out, f)
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        // Parse now, as DuckDB would, so syntax errors surface here.
        if sql::special(sql).is_none() {
            self.db.parse(sql)?;
        }
        Ok(Statement {
            conn: self,
            sql: sql.to_owned(),
            columns: None,
        })
    }

    /// Same as [`Connection::prepare`]; parses are cached per database.
    pub fn prepare_cached(&self, sql: &str) -> Result<Statement<'_>> {
        self.prepare(sql)
    }

    /// Bulk-append `rows` rows to `table`: `columns` lines up with the
    /// table's columns (`None` = the column default), cast to their types.
    pub fn append_columns(
        &self,
        table: &str,
        columns: Vec<Option<datafusion::arrow::array::ArrayRef>>,
        rows: usize,
    ) -> Result<usize> {
        let mut tx = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.db.append_columns(self.id, &mut tx, table, columns, rows)
    }

    /// Whether this connection has an open transaction.
    pub fn is_autocommit(&self) -> bool {
        self.tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
    }
}

fn first_row<T>(out: &Output, f: impl FnOnce(&Row<'_>) -> Result<T>) -> Result<T> {
    for batch in &out.batches {
        if batch.num_rows() > 0 {
            return f(&Row {
                batch,
                schema: &out.schema,
                index: 0,
            });
        }
    }
    Err(Error::QueryReturnedNoRows)
}

// ── Statement / rows ─────────────────────────────────────────────────────────

/// A prepared statement.
pub struct Statement<'conn> {
    conn: &'conn Connection,
    sql: String,
    columns: Option<SchemaRef>,
}

impl Statement<'_> {
    fn run<P: Params>(&mut self, params: P) -> Result<Output> {
        let out = self.conn.run_sql(&self.sql, &scalars(&params))?;
        self.columns = Some(out.schema.clone());
        Ok(out)
    }

    pub fn execute<P: Params>(&mut self, params: P) -> Result<usize> {
        self.run(params).map(|o| o.changes)
    }

    pub fn query<P: Params>(&mut self, params: P) -> Result<Rows> {
        Ok(Rows::new(self.run(params)?))
    }

    pub fn query_map<T, P, F>(&mut self, params: P, f: F) -> Result<MappedRows<F>>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<T>,
    {
        Ok(MappedRows {
            rows: self.query(params)?,
            f,
        })
    }

    pub fn query_and_then<T, E, P, F>(&mut self, params: P, f: F) -> Result<AndThenRows<F>>
    where
        P: Params,
        E: From<Error>,
        F: FnMut(&Row<'_>) -> std::result::Result<T, E>,
    {
        Ok(AndThenRows {
            rows: self.query(params)?,
            f,
        })
    }

    pub fn query_row<T, P, F>(&mut self, params: P, f: F) -> Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let out = self.run(params)?;
        first_row(&out, f)
    }

    pub fn exists<P: Params>(&mut self, params: P) -> Result<bool> {
        Ok(self.run(params)?.batches.iter().any(|b| b.num_rows() > 0))
    }

    /// Column names of the last result (or of a planning run, if none yet).
    pub fn column_names(&mut self) -> Vec<String> {
        self.schema()
            .map(|s| s.fields().iter().map(|f| f.name().clone()).collect())
            .unwrap_or_default()
    }

    pub fn column_count(&mut self) -> usize {
        self.schema().map_or(0, |s| s.fields().len())
    }

    fn schema(&mut self) -> Option<SchemaRef> {
        if self.columns.is_none() {
            // Plan without running: a LIMIT 0 copy of a query.
            let mut stmts = sql::parse(&self.sql).ok()?;
            let stmt = stmts.pop()?;
            if let ast::Statement::Query(_) = stmt {
                let n = {
                    let mut s = stmt.clone();
                    sql::placeholder_count(&mut s)
                };
                let nulls = vec![ScalarValue::Null; n];
                let mut tx = self.conn.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let out = self.conn.db.run(self.conn.id, &mut tx, &stmt, &nulls).ok()?;
                self.columns = Some(out.schema);
            }
        }
        self.columns.clone()
    }
}

/// Rows of a result, walked with [`Rows::next`].
pub struct Rows {
    out: Output,
    batch: usize,
    row: usize,
    started: bool,
}

impl Rows {
    fn new(out: Output) -> Rows {
        Rows {
            out,
            batch: 0,
            row: 0,
            started: false,
        }
    }

    /// The next row, or `None` at the end.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<Row<'_>>> {
        if self.started {
            self.row += 1;
        }
        self.started = true;
        while let Some(b) = self.out.batches.get(self.batch) {
            if self.row < b.num_rows() {
                return Ok(Some(Row {
                    batch: &self.out.batches[self.batch],
                    schema: &self.out.schema,
                    index: self.row,
                }));
            }
            self.batch += 1;
            self.row = 0;
        }
        Ok(None)
    }

    /// Map every remaining row.
    pub fn mapped<T, F: FnMut(&Row<'_>) -> Result<T>>(self, f: F) -> MappedRows<F> {
        MappedRows { rows: self, f }
    }
}

/// Iterator returned by [`Statement::query_map`].
pub struct MappedRows<F> {
    rows: Rows,
    f: F,
}

impl<T, F: FnMut(&Row<'_>) -> Result<T>> Iterator for MappedRows<F> {
    type Item = Result<T>;
    fn next(&mut self) -> Option<Result<T>> {
        match self.rows.next() {
            Ok(Some(row)) => Some((self.f)(&row)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

/// Iterator returned by [`Statement::query_and_then`].
pub struct AndThenRows<F> {
    rows: Rows,
    f: F,
}

impl<T, E: From<Error>, F: FnMut(&Row<'_>) -> std::result::Result<T, E>> Iterator for AndThenRows<F> {
    type Item = std::result::Result<T, E>;
    fn next(&mut self) -> Option<Self::Item> {
        match self.rows.next() {
            Ok(Some(row)) => Some((self.f)(&row)),
            Ok(None) => None,
            Err(e) => Some(Err(e.into())),
        }
    }
}

/// One result row.
pub struct Row<'a> {
    batch: &'a RecordBatch,
    schema: &'a SchemaRef,
    index: usize,
}

/// A column position or name.
pub trait RowIndex {
    fn idx(&self, row: &Row<'_>) -> Result<usize>;
}

impl RowIndex for usize {
    fn idx(&self, row: &Row<'_>) -> Result<usize> {
        if *self < row.batch.num_columns() {
            Ok(*self)
        } else {
            Err(Error::InvalidColumnIndex(*self))
        }
    }
}

impl RowIndex for &str {
    fn idx(&self, row: &Row<'_>) -> Result<usize> {
        let fields = row.schema.fields();
        fields
            .iter()
            .position(|f| f.name() == self)
            .or_else(|| fields.iter().position(|f| f.name().eq_ignore_ascii_case(self)))
            // DataFusion names an unaliased expression column by its full
            // qualified form; match on the last segment too.
            .or_else(|| {
                fields.iter().position(|f| {
                    f.name()
                        .rsplit('.')
                        .next()
                        .is_some_and(|n| n.eq_ignore_ascii_case(self))
                })
            })
            .ok_or_else(|| Error::InvalidColumnName((*self).to_owned()))
    }
}

impl Row<'_> {
    /// Column `idx` converted to `T`.
    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T> {
        let i = idx.idx(self)?;
        let v = Value::from_array(self.batch.column(i), self.index);
        T::column_result(&v).map_err(|e| match e {
            Error::InvalidType(m) => Error::InvalidType(format!("column {i}: {m}")),
            e => e,
        })
    }

    /// Like [`Row::get`], panicking on error.
    pub fn get_unwrap<I: RowIndex, T: FromSql>(&self, idx: I) -> T {
        self.get(idx).unwrap_or_else(|e| panic!("Row::get_unwrap: {e}"))
    }

    /// The raw value of column `idx`.
    pub fn get_ref<I: RowIndex>(&self, idx: I) -> Result<Value> {
        let i = idx.idx(self)?;
        Ok(Value::from_array(self.batch.column(i), self.index))
    }

    pub fn column_count(&self) -> usize {
        self.batch.num_columns()
    }

    pub fn column_name(&self, i: usize) -> Result<&str> {
        self.schema
            .fields()
            .get(i)
            .map(|f| f.name().as_str())
            .ok_or(Error::InvalidColumnIndex(i))
    }
}

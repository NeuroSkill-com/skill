// SPDX-License-Identifier: GPL-3.0-only
//! The embedded database: tables held in memory as Arrow record batches,
//! queried with DataFusion, persisted as Parquet checkpoints plus a WAL
//! (see [`storage`]).
//!
//! DataFusion plans and runs every query. What it has no notion of — row
//! storage, `INSERT`/`UPDATE`/`DELETE` with `ON CONFLICT` and `RETURNING`,
//! unique keys, sequences, transactions, DDL — is done here ([`dml`], [`ddl`]).
//! UPDATE and DELETE still let DataFusion find the affected rows: the target
//! table is exposed with a hidden `__rowid` column and the statement's
//! `WHERE` (and `FROM`/`USING`, subqueries…) run as a query over it.
//!
//! Concurrency: readers take a snapshot (`Arc<State>`) and never block.
//! Writers are serialized by [`WriterLock`]; an explicit transaction holds it
//! from `BEGIN` to `COMMIT`/`ROLLBACK` and works on a private copy of the
//! state. A write is validated completely before anything is applied, so a
//! failed statement changes nothing.

pub mod catalog;
mod ddl;
mod dml;
mod fast;
mod scan;
pub mod sql;
pub mod storage;
pub mod table;
mod udf;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, RwLock};

use datafusion::arrow::array::{ArrayRef, RecordBatch};
use datafusion::arrow::datatypes::{Schema, SchemaRef};
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::parser::Statement as DfStatement;
use datafusion::sql::sqlparser::ast::Statement;

use catalog::{SeqDef, TableDef};
use storage::{Op, Wal};
pub use table::Table;
pub use udf::Sequences;

use crate::Error;

/// WAL size that triggers a checkpoint after a commit.
const CHECKPOINT_BYTES: u64 = 32 << 20;
/// The hidden row-position column exposed to UPDATE/DELETE planning.
pub const ROWID: &str = "__rowid";

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("skill-db")
        .enable_all()
        .build()
        .expect("skill-db runtime")
});

/// Run a DataFusion future to completion from synchronous code — including
/// from inside another Tokio runtime (the daemon's): the future is polled on
/// this thread, and anything DataFusion spawns runs on our own runtime.
pub fn block<F: std::future::Future>(f: F) -> F::Output {
    let _guard = RUNTIME.enter();
    futures::executor::block_on(f)
}

fn df(e: datafusion::error::DataFusionError) -> Error {
    Error::Sql(e.strip_backtrace())
}

fn arrow(e: datafusion::arrow::error::ArrowError) -> Error {
    Error::Sql(e.to_string())
}

/// One query: the shared DataFusion state and what it sees.
pub struct Query {
    ctx: SessionContext,
    frame: scan::Frame,
}

impl Query {
    /// Make `provider` visible as `name` to this query only.
    pub fn register(&mut self, name: &str, provider: Arc<dyn datafusion::catalog::TableProvider>) {
        self.frame.extra.insert(name.to_owned(), provider);
    }
}

/// Result of one statement.
#[derive(Debug, Clone)]
pub struct Output {
    pub schema: SchemaRef,
    pub batches: Vec<RecordBatch>,
    /// Rows inserted, updated or deleted.
    pub changes: usize,
}

impl Output {
    pub fn empty() -> Output {
        Output {
            schema: Arc::new(Schema::empty()),
            batches: Vec::new(),
            changes: 0,
        }
    }

    fn changed(changes: usize) -> Output {
        Output {
            changes,
            ..Output::empty()
        }
    }
}

/// Everything a reader sees: the tables at one point in time.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub tables: BTreeMap<String, Arc<Table>>,
}

impl State {
    pub fn table(&self, name: &str) -> Result<&Arc<Table>, Error> {
        self.tables
            .get(name)
            .or_else(|| {
                self.tables
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, t)| t)
            })
            .ok_or_else(|| Error::Sql(format!("Catalog Error: Table with name {name} does not exist!")))
    }

    fn apply(&mut self, op: &Op) -> Result<(), Error> {
        match op {
            Op::SetDef(def) => match self.tables.get_mut(&def.name) {
                Some(t) => {
                    let t = Arc::make_mut(t);
                    t.def = def.clone();
                    t.rebuild_keys()?;
                }
                None => {
                    self.tables.insert(def.name.clone(), Arc::new(Table::new(def.clone())));
                }
            },
            Op::DropTable(name) => {
                self.tables.remove(name);
            }
            Op::Append { table, .. }
            | Op::Delete { table, .. }
            | Op::Update { table, .. }
            | Op::Replace { table, .. } => {
                let t = self
                    .tables
                    .get_mut(table)
                    .ok_or_else(|| Error::Sql(format!("WAL refers to missing table {table}")))?;
                Arc::make_mut(t).apply(op)?;
            }
            Op::SeqCreate { .. } | Op::SeqDrop(_) => {}
        }
        Ok(())
    }
}

/// Serializes writers. Owned by a connection id, so an open transaction
/// keeps it across statements.
#[derive(Default)]
struct WriterLock {
    owner: Mutex<Option<(u64, std::thread::ThreadId)>>,
    cv: Condvar,
}

impl WriterLock {
    fn acquire(&self, conn: u64) -> Result<(), Error> {
        let me = std::thread::current().id();
        let mut g = self.owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            match *g {
                None => {
                    *g = Some((conn, me));
                    return Ok(());
                }
                Some((c, _)) if c == conn => return Ok(()),
                // Waiting would never end: this thread holds the lock
                // through another connection's open transaction.
                Some((_, t)) if t == me => {
                    return Err(Error::Sql(
                        "TransactionContext Error: a transaction open on another connection of this thread \
                         blocks this write"
                            .into(),
                    ))
                }
                Some(_) => g = self.cv.wait(g).unwrap_or_else(std::sync::PoisonError::into_inner),
            }
        }
    }

    fn release(&self, conn: u64) {
        let mut g = self.owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if g.is_some_and(|(c, _)| c == conn) {
            *g = None;
            self.cv.notify_all();
        }
    }
}

struct WriterGuard<'a> {
    lock: &'a WriterLock,
    conn: u64,
}

impl Drop for WriterGuard<'_> {
    fn drop(&mut self) {
        self.lock.release(self.conn);
    }
}

/// An open transaction: a private copy of the state and the ops to log at
/// commit.
pub struct Tx {
    state: Arc<State>,
    ops: Vec<Op>,
}

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

pub fn next_conn_id() -> u64 {
    NEXT_CONN.fetch_add(1, Ordering::Relaxed)
}

/// One database (a directory on disk, or in memory).
pub struct Database {
    dir: Option<PathBuf>,
    state: RwLock<Arc<State>>,
    seqs: Arc<Sequences>,
    writer: WriterLock,
    wal: Mutex<Option<Wal>>,
    parsed: Mutex<HashMap<String, Arc<Vec<Statement>>>>,
    base: std::sync::OnceLock<SessionState>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database").field("dir", &self.dir).finish()
    }
}

impl Database {
    pub fn in_memory() -> Database {
        Database {
            dir: None,
            state: RwLock::default(),
            seqs: Arc::default(),
            writer: WriterLock::default(),
            wal: Mutex::new(None),
            parsed: Mutex::default(),
            base: std::sync::OnceLock::new(),
        }
    }

    /// Open (creating) the database directory `dir`: load the checkpoint,
    /// replay the WAL.
    pub fn open(dir: &Path) -> Result<Database, Error> {
        std::fs::create_dir_all(dir).map_err(|e| Error::Io(format!("{}: {e}", dir.display())))?;
        let loaded = storage::load(dir)?;
        let mut state = State::default();
        for t in loaded.tables {
            let table = Table::with_batches(t.def, t.batches)?;
            state.tables.insert(table.def.name.clone(), Arc::new(table));
        }
        let mut seqs = loaded.sequences;
        for record in &loaded.wal {
            for op in &record.ops {
                match op {
                    Op::SeqCreate { name, def } => {
                        seqs.insert(name.clone(), *def);
                    }
                    Op::SeqDrop(name) => {
                        seqs.remove(name);
                    }
                    _ => state.apply(op)?,
                }
            }
            seqs.extend(record.seqs.iter().map(|(k, v)| (k.clone(), *v)));
        }
        storage::remove_stale(dir, loaded.generation);
        let wal = Wal::open(dir, loaded.generation, loaded.wal_len)?;
        let db = Database {
            dir: Some(dir.to_path_buf()),
            state: RwLock::new(Arc::new(state)),
            seqs: Arc::new(Sequences {
                map: Mutex::new(seqs.into_iter().collect()),
                ..Default::default()
            }),
            writer: WriterLock::default(),
            wal: Mutex::new(Some(wal)),
            parsed: Mutex::default(),
            base: std::sync::OnceLock::new(),
        };
        if loaded.wal_len > CHECKPOINT_BYTES / 4 {
            db.checkpoint()?;
        }
        Ok(db)
    }

    pub fn snapshot(&self) -> Arc<State> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn seqs(&self) -> &Arc<Sequences> {
        &self.seqs
    }

    pub fn parse(&self, sql: &str) -> Result<Arc<Vec<Statement>>, Error> {
        let mut cache = self.parsed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(p) = cache.get(sql) {
            return Ok(p.clone());
        }
        let parsed = Arc::new(sql::parse(sql)?);
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(sql.to_owned(), parsed.clone());
        Ok(parsed)
    }

    fn seq_values(&self) -> BTreeMap<String, SeqDef> {
        let map = self.seqs.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.iter().map(|(k, v)| (k.clone(), *v)).collect()
    }

    /// Log `ops` (plus sequence values if any were drawn). In memory: no-op.
    fn log(&self, ops: &[Op]) -> Result<(), Error> {
        let dirty = self.seqs.dirty.swap(false, Ordering::Relaxed);
        if ops.is_empty() && !dirty {
            return Ok(());
        }
        let mut wal = self.wal.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(wal) = wal.as_mut() else {
            return Ok(());
        };
        let seqs = if dirty { self.seq_values() } else { BTreeMap::new() };
        wal.append(ops, &seqs)
    }

    /// Write a checkpoint and empty the WAL. Blocks writers meanwhile.
    pub fn checkpoint(&self) -> Result<(), Error> {
        if self.dir.is_none() {
            return Ok(());
        }
        let conn = next_conn_id();
        self.writer.acquire(conn)?;
        let _guard = WriterGuard {
            lock: &self.writer,
            conn,
        };
        self.checkpoint_locked()
    }

    fn checkpoint_locked(&self) -> Result<(), Error> {
        let state = self.snapshot();
        let tables: Vec<(&TableDef, Vec<RecordBatch>)> =
            state.tables.values().map(|t| (&t.def, t.batches.clone())).collect();
        let seqs = self.seq_values();
        self.seqs.dirty.store(false, Ordering::Relaxed);
        let mut wal = self.wal.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match wal.as_mut() {
            Some(w) => w.checkpoint(&tables, &seqs),
            None => Ok(()),
        }
    }

    fn wal_len(&self) -> u64 {
        let wal = self.wal.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        wal.as_ref().map_or(0, Wal::bytes)
    }

    /// DataFusion's state for this database — built-in and our functions,
    /// settings, and the snapshot catalog ([`scan::SnapCatalogList`]) —
    /// built once; a query clones it (an Arc).
    fn base_state(&self) -> SessionState {
        self.base
            .get_or_init(|| {
                let config = SessionConfig::new()
                    .with_target_partitions(1)
                    .with_information_schema(true)
                    .with_create_default_catalog_and_schema(false)
                    .with_default_catalog_and_schema("memory", "main")
                    .set_str("datafusion.sql_parser.default_null_ordering", "nulls_last")
                    .set_str("datafusion.sql_parser.dialect", "duckdb")
                    .set_str("datafusion.explain.show_statistics", "false");
                let ctx = SessionContext::new_with_config(config);
                udf::register(&ctx, &self.seqs);
                SessionStateBuilder::new_from_existing(ctx.state())
                    .with_catalog_list(Arc::new(scan::SnapCatalogList))
                    .build()
            })
            .clone()
    }

    /// A query over `state`'s tables, with `rowid_table` exposed with the
    /// hidden [`ROWID`] column. (`_sql` is unused: every table is resolvable.)
    pub fn context(&self, state: &State, _sql: &str, rowid_table: Option<&str>) -> Result<Query, Error> {
        Ok(Query {
            ctx: SessionContext::new_with_state(self.base_state()),
            frame: scan::Frame {
                tables: state.tables.clone(),
                rowid: rowid_table.map(str::to_owned),
                extra: BTreeMap::new(),
            },
        })
    }

    /// Plan and run a read-only statement (already bound and rewritten).
    pub fn query(&self, q: &Query, stmt: Statement) -> Result<Output, Error> {
        // Tables resolve from this query's frame while it is planned (the
        // physical plan, built below too, captures each table's snapshot).
        let _frame = q.frame.enter();
        let ctx = &q.ctx;
        block(async {
            let plan = ctx
                .state()
                .statement_to_plan(DfStatement::Statement(Box::new(stmt)))
                .await
                .map_err(df)?;
            let schema: SchemaRef = Arc::new(plan.schema().as_arrow().clone());
            let batches = ctx
                .execute_logical_plan(plan)
                .await
                .map_err(df)?
                .collect()
                .await
                .map_err(df)?;
            Ok(Output {
                schema,
                batches,
                changes: 0,
            })
        })
    }

    /// Run one statement for connection `conn` with its transaction slot.
    pub fn run(
        &self,
        conn: u64,
        tx: &mut Option<Tx>,
        stmt: &Statement,
        params: &[datafusion::common::ScalarValue],
    ) -> Result<Output, Error> {
        let mut stmt = stmt.clone();
        sql::bind(&mut stmt, params)?;
        sql::rewrite(&mut stmt);
        let out = match &stmt {
            Statement::Query(_) | Statement::Explain { .. } => {
                let state = tx.as_ref().map_or_else(|| self.snapshot(), |t| t.state.clone());
                match fast::point_query(&state, &stmt) {
                    Some(out) => out,
                    None => {
                        let ctx = self.context(&state, "", None)?;
                        self.query(&ctx, stmt)
                    }
                }
            }
            Statement::StartTransaction { .. } => self.begin(conn, tx).map(|()| Output::empty()),
            Statement::Commit { .. } => self.commit(conn, tx).map(|()| Output::empty()),
            Statement::Rollback { .. } => {
                self.rollback(conn, tx);
                Ok(Output::empty())
            }
            Statement::Pragma { .. } | Statement::Set(_) => Ok(Output::empty()),
            _ => self.write(conn, tx, stmt),
        };
        // `nextval` in a read (`SELECT nextval(…)`) still has to be durable.
        if tx.is_none() && self.seqs.dirty.load(Ordering::Relaxed) {
            self.log(&[])?;
        }
        out
    }

    fn begin(&self, conn: u64, tx: &mut Option<Tx>) -> Result<(), Error> {
        if tx.is_some() {
            return Err(Error::Sql(
                "TransactionContext Error: cannot start a transaction within a transaction".into(),
            ));
        }
        self.writer.acquire(conn)?;
        *tx = Some(Tx {
            state: self.snapshot(),
            ops: Vec::new(),
        });
        Ok(())
    }

    fn commit(&self, conn: u64, tx: &mut Option<Tx>) -> Result<(), Error> {
        let Some(t) = tx.take() else {
            return Err(Error::Sql(
                "TransactionContext Error: cannot commit - no transaction is active".into(),
            ));
        };
        let result = self.log(&t.ops).map(|()| {
            *self.state.write().unwrap_or_else(std::sync::PoisonError::into_inner) = t.state;
        });
        self.writer.release(conn);
        result?;
        self.maybe_checkpoint();
        Ok(())
    }

    pub fn rollback(&self, conn: u64, tx: &mut Option<Tx>) {
        if tx.take().is_some() {
            self.writer.release(conn);
        }
    }

    fn maybe_checkpoint(&self) {
        if self.wal_len() > CHECKPOINT_BYTES {
            if let Err(e) = self.checkpoint() {
                eprintln!("[skill-db] checkpoint of {:?} failed: {e}", self.dir);
            }
        }
    }

    /// A data-changing statement: plan it (reads only), then apply and log.
    fn write(&self, conn: u64, tx: &mut Option<Tx>, stmt: Statement) -> Result<Output, Error> {
        let auto = tx.is_none();
        let _guard = if auto {
            self.writer.acquire(conn)?;
            Some(WriterGuard {
                lock: &self.writer,
                conn,
            })
        } else {
            None
        };
        let base = tx.as_ref().map_or_else(|| self.snapshot(), |t| t.state.clone());
        let (ops, out) = self.plan_write(&base, stmt)?;
        drop(base);
        let (table_ops, seq_ops): (Vec<Op>, Vec<Op>) = ops
            .into_iter()
            .partition(|op| !matches!(op, Op::SeqCreate { .. } | Op::SeqDrop(_)));
        if !seq_ops.is_empty() {
            // Sequences are not transactional: applied and logged at once.
            self.apply_seq_ops(&seq_ops);
            self.log(&seq_ops)?;
        }
        if table_ops.is_empty() {
            return Ok(out);
        }
        match tx {
            None => {
                {
                    let mut guard = self.state.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut next = guard.clone();
                    {
                        let st = Arc::make_mut(&mut next);
                        for op in &table_ops {
                            st.apply(op)?;
                        }
                    }
                    self.log(&table_ops)?;
                    *guard = next;
                }
                self.maybe_checkpoint_locked();
            }
            Some(t) => {
                let st = Arc::make_mut(&mut t.state);
                for op in &table_ops {
                    st.apply(op)?;
                }
                t.ops.extend(table_ops);
            }
        }
        Ok(out)
    }

    /// Checkpoint from inside a write (the writer lock is already held).
    fn maybe_checkpoint_locked(&self) {
        if self.wal_len() > CHECKPOINT_BYTES {
            if let Err(e) = self.checkpoint_locked() {
                eprintln!("[skill-db] checkpoint of {:?} failed: {e}", self.dir);
            }
        }
    }

    fn apply_seq_ops(&self, ops: &[Op]) {
        let mut map = self.seqs.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for op in ops {
            match op {
                Op::SeqCreate { name, def } => {
                    map.insert(name.clone(), *def);
                }
                Op::SeqDrop(name) => {
                    map.remove(name);
                }
                _ => {}
            }
        }
    }

    fn plan_write(&self, base: &State, stmt: Statement) -> Result<(Vec<Op>, Output), Error> {
        match stmt {
            Statement::Insert(ins) => self.plan_insert(base, ins),
            Statement::Update(upd) => self.plan_update(base, upd),
            Statement::Delete(del) => self.plan_delete(base, del),
            other => self.plan_ddl(base, other),
        }
    }

    /// Bulk-append rows — the importers' path. `columns` lines up with the
    /// table's columns; `None` takes the column default. Values are cast to
    /// the column types.
    pub fn append_columns(
        &self,
        conn: u64,
        tx: &mut Option<Tx>,
        table: &str,
        columns: Vec<Option<ArrayRef>>,
        rows: usize,
    ) -> Result<usize, Error> {
        let base = tx.as_ref().map_or_else(|| self.snapshot(), |t| t.state.clone());
        let t = base.table(table)?.clone();
        if columns.len() != t.def.columns.len() {
            return Err(Error::Sql(format!(
                "append to {table}: {} columns for {}",
                columns.len(),
                t.def.columns.len()
            )));
        }
        let mut arrays = Vec::with_capacity(columns.len());
        for (c, a) in columns.into_iter().enumerate() {
            arrays.push(match a {
                Some(a) => dml::cast_to(&a, &t.def, c)?,
                None => self.default_values(&base, &t.def, c, rows)?,
            });
        }
        let batch = RecordBatch::try_new(t.def.schema(), arrays).map_err(arrow)?;
        dml::check_not_null(&t.def, &batch)?;
        let mut probe = (*t).clone();
        probe.batches.push(batch.clone());
        probe.rebuild_keys()?;
        drop(probe);
        let op = Op::Append {
            table: t.def.name.clone(),
            batch,
        };
        drop(base);
        match tx {
            Some(tx) => {
                Arc::make_mut(&mut tx.state).apply(&op)?;
                tx.ops.push(op);
            }
            None => {
                self.writer.acquire(conn)?;
                let _g = WriterGuard {
                    lock: &self.writer,
                    conn,
                };
                let mut guard = self.state.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut next = guard.clone();
                Arc::make_mut(&mut next).apply(&op)?;
                self.log(std::slice::from_ref(&op))?;
                *guard = next;
            }
        }
        Ok(rows)
    }

    /// Advance sequence `name` so it never returns a value below `floor`
    /// (after rows that carry their own ids were imported).
    pub fn raise_sequence(&self, name: &str, floor: i64) -> Result<(), Error> {
        {
            let mut map = self.seqs.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let seq = map
                .get_mut(name)
                .ok_or_else(|| Error::Sql(format!("Catalog Error: Sequence with name {name} does not exist!")))?;
            if seq.next >= floor {
                return Ok(());
            }
            seq.next = floor;
        }
        self.seqs.dirty.store(true, Ordering::Relaxed);
        self.log(&[])
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if self.wal_len() > 0 {
            if let Err(e) = self.checkpoint_locked() {
                eprintln!("[skill-db] closing checkpoint of {:?} failed: {e}", self.dir);
            }
        }
    }
}

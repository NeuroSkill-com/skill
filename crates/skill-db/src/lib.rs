// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
//! `skill-db` — the embedded SQL stores: DataFusion over in-memory Arrow
//! tables, persisted as Parquet checkpoints plus a write-ahead log (see
//! [`engine`]), one shared instance per database, and the one-time imports
//! of the SQLite and DuckDB files that preceded it.
//!
//! # Files
//!
//! A database is a directory, `<name>.skdb/` (`catalog.json`, one Parquet
//! file per table, `wal.<generation>.log`). Every change is in the WAL and
//! fsynced before the statement returns; the WAL is folded into fresh
//! Parquet files once it grows past 32 MiB, on `CHECKPOINT`, and when the
//! last connection to an idle database is dropped.
//!
//! # Why a registry
//!
//! All connections to one database must share one in-memory instance, or two
//! writers would each log over the other. Every store goes through [`open`],
//! which keeps one instance per path and hands out connections to it.
//! Connections are independent for transactions.
//!
//! # Migrating from SQLite and DuckDB
//!
//! [`open_store`] imports, once, `<name>.sqlite` (read by `sqlite_file`, with
//! no SQLite library) and — with the `legacy-duckdb` feature, off by default
//! (without it a `<name>.duckdb` is logged and left alone) — `<name>.duckdb`
//! into the tables the store's DDL just created, matching columns by name and
//! coercing types. Row counts are verified, the import is recorded in
//! `_skill_import`, and only then is the old file renamed to `*.bak` — kept,
//! not deleted, so a release can be rolled back.
//!
//! # SQL dialect notes for store code
//!
//! Store SQL is DuckDB's dialect, translated where DataFusion differs (see
//! `engine::sql`). Keep to what is listed there and in the module tests:
//!
//! - `INTEGER` is 32-bit: timestamps and ids must be `BIGINT`. `REAL` is
//!   32-bit: use `DOUBLE`.
//! - Ids come from a sequence, `id BIGINT PRIMARY KEY DEFAULT nextval('seq')`,
//!   and inserts that need the id use `RETURNING id`. List the sequence in
//!   [`StoreSchema`] so it is created before the DDL and re-seeded after an
//!   import.
//! - `/` on integers is float division (`//` is integer division); `LIKE`
//!   is case-sensitive (`ILIKE` is not); two-argument `max(a, b)` is
//!   `greatest(a, b)`; bare columns outside `GROUP BY` are an error.
//! - Indexes are accepted and kept for their names; tables are scanned in
//!   memory. UNIQUE / PRIMARY KEY are enforced.

mod api;
pub mod engine;
#[cfg(feature = "legacy-duckdb")]
mod legacy_duckdb;
mod sqlite_file;
mod value;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use datafusion::arrow::array::ArrayRef;

pub use api::{
    params_from_iter, AndThenRows, Connection, Error, MappedRows, OptionalExt, Params, ParamsFromIter, Row, RowIndex,
    Rows, Statement,
};
pub use value::{FromSql, ToSql, Value, ValueRef};

/// `Result` over [`Error`].
pub type DbResult<T> = Result<T, Error>;

use engine::Database;

/// Normalised registry key: absolute, with `.`/`..` resolved where the path
/// (or its parent) exists, so two spellings of one path share an instance.
fn key(path: &Path) -> PathBuf {
    if let Ok(p) = path.canonicalize() {
        return p;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent
            .canonicalize()
            .map(|p| p.join(name))
            .unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

/// Idle instances kept open after their last connection is dropped. Per-day
/// EEG databases mean a scan over history touches many of them; keeping every
/// one resident would hold all their rows in memory.
const MAX_IDLE_INSTANCES: usize = 8;

/// A connection handed out by [`open`]. Derefs to [`Connection`]; while any
/// `Conn` for a database is alive its instance stays registered, so a later
/// `open` of the same path always shares it.
pub struct Conn {
    inner: Connection,
    _lease: Arc<()>,
}

impl Conn {
    /// Another connection to the same instance (independent transaction
    /// state), holding its own lease.
    pub fn try_clone(&self) -> DbResult<Conn> {
        Ok(Conn {
            inner: self.inner.try_clone()?,
            _lease: self._lease.clone(),
        })
    }
}

impl std::ops::Deref for Conn {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.inner
    }
}

impl std::ops::DerefMut for Conn {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.inner
    }
}

struct Entry {
    db: Arc<Database>,
    lease: Arc<()>,
    last_used: std::time::Instant,
}

impl Entry {
    fn idle(&self) -> bool {
        Arc::strong_count(&self.lease) == 1
    }
}

static REGISTRY: LazyLock<Mutex<HashMap<PathBuf, Entry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn registry() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Entry>> {
    REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Close the least recently used idle instances beyond the cap.
fn evict_idle(reg: &mut HashMap<PathBuf, Entry>, keep: &Path) {
    let mut idle: Vec<(std::time::Instant, PathBuf)> = reg
        .iter()
        .filter(|(k, e)| e.idle() && k.as_path() != keep)
        .map(|(k, e)| (e.last_used, k.clone()))
        .collect();
    if idle.len() <= MAX_IDLE_INSTANCES {
        return;
    }
    idle.sort();
    for (_, k) in idle.into_iter().take(reg.len().saturating_sub(MAX_IDLE_INSTANCES)) {
        if reg.get(&k).is_some_and(Entry::idle) {
            reg.remove(&k);
        }
    }
}

/// A connection to the database at `path` (a directory), creating it if
/// needed. All callers in the process share one instance.
pub fn open(path: &Path) -> DbResult<Conn> {
    let k = key(path);
    let mut reg = registry();
    if let Some(e) = reg.get_mut(&k) {
        e.last_used = std::time::Instant::now();
        return Ok(Conn {
            inner: Connection::new(e.db.clone()),
            _lease: e.lease.clone(),
        });
    }
    let db = Arc::new(Database::open(&k)?);
    let lease = Arc::new(());
    let conn = Conn {
        inner: Connection::new(db.clone()),
        _lease: lease.clone(),
    };
    reg.insert(
        k.clone(),
        Entry {
            db,
            lease,
            last_used: std::time::Instant::now(),
        },
    );
    evict_idle(&mut reg, &k);
    Ok(conn)
}

/// Checkpoint every open database: its WAL is folded into fresh Parquet
/// files, so the next start loads them without replaying a log. For a clean
/// shutdown — the registry is a static, so nothing drops (and checkpoints)
/// the instances when the process exits. Returns how many were written.
pub fn checkpoint_all() -> usize {
    let dbs: Vec<(PathBuf, Arc<Database>)> = registry().iter().map(|(k, e)| (k.clone(), e.db.clone())).collect();
    let mut done = 0;
    for (path, db) in dbs {
        match db.checkpoint() {
            Ok(()) => done += 1,
            Err(e) => eprintln!("[skill-db] checkpoint of {} failed: {e}", path.display()),
        }
    }
    done
}

/// Number of instances currently registered (open databases).
pub fn open_instances() -> usize {
    registry().len()
}

/// Schema of a store: DDL plus the id sequences its inserts draw from.
pub struct StoreSchema<'a> {
    /// `CREATE … IF NOT EXISTS` statements and idempotent migrations.
    pub ddl: &'a str,
    /// Tables to bring over from the legacy SQLite file, in dependency order.
    pub import_tables: &'a [&'a str],
    /// `(sequence, table, id column)` — created, and re-seeded after an import.
    pub sequences: &'a [(&'a str, &'a str, &'a str)],
}

static INITIALIZED: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// [`open`] a store's database, setting it up on the first open per process:
/// run the DDL, create sequences, import `<name>.duckdb` / `<name>.sqlite` if
/// still there, and re-seed sequences past imported ids. Later opens share
/// the instance.
///
/// A failed import is logged and leaves the old file for the next start;
/// the store still opens (empty) rather than taking its feature down.
pub fn open_store(path: &Path, schema: &StoreSchema<'_>) -> anyhow::Result<Conn> {
    let conn = open(path)?;
    let k = key(path);
    let mut init = INITIALIZED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if init.contains(&k) {
        return Ok(conn);
    }
    // Sequences first: column defaults reference them.
    for (seq, _, _) in schema.sequences {
        ensure_sequence(&conn, seq)?;
    }
    conn.execute_batch(schema.ddl)?;
    let mut imported = false;
    #[cfg(feature = "legacy-duckdb")]
    match legacy_duckdb::import(&conn, &legacy_duckdb_path(path)) {
        Ok(Some(_)) => imported = true,
        Ok(None) => {}
        Err(e) => eprintln!(
            "[skill-db] DuckDB import into {} failed, will retry next start: {e:#}",
            path.display()
        ),
    }
    #[cfg(not(feature = "legacy-duckdb"))]
    if legacy_duckdb_path(path).exists() {
        eprintln!(
            "[skill-db] {} is a store from 0.1.4 or earlier; this build has no DuckDB importer \
             (skill-db feature `legacy-duckdb`), so it is left as it is",
            legacy_duckdb_path(path).display()
        );
    }
    match import_sqlite(&conn, &legacy_sqlite_path(path), schema.import_tables) {
        Ok(Some(_)) => imported = true,
        Ok(None) => {}
        Err(e) => eprintln!(
            "[skill-db] SQLite import into {} failed, will retry next start: {e:#}",
            path.display()
        ),
    }
    if imported {
        for (seq, table, col) in schema.sequences {
            reseed_sequence(&conn, seq, table, col)?;
        }
    }
    init.insert(k);
    Ok(conn)
}

/// Whether the store at `path` exists — as a database, or as a legacy file
/// [`open_store`] would import. For read paths that must not create an empty
/// database as a side effect.
pub fn store_exists(path: &Path) -> bool {
    path.exists() || legacy_sqlite_path(path).exists() || legacy_duckdb_path(path).exists()
}

/// Open only if the database already exists.
pub fn open_existing(path: &Path) -> Option<DbResult<Conn>> {
    let registered = registry().contains_key(&key(path));
    (registered || path.exists()).then(|| open(path))
}

/// An isolated in-memory database (tests, scratch work).
pub fn open_in_memory() -> DbResult<Connection> {
    Connection::open_in_memory()
}

/// Drop the shared instance for `path` so it can be deleted or replaced.
/// Returns `false` — and keeps the instance — while any [`Conn`] for it is
/// still alive: dropping it then would let the next `open` start a second
/// instance whose writes the first would overwrite.
pub fn forget(path: &Path) -> bool {
    let k = key(path);
    let mut reg = registry();
    if reg.get(&k).is_some_and(|e| !e.idle()) {
        return false;
    }
    reg.remove(&k);
    INITIALIZED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&k);
    true
}

/// Remove a database. Fails with `WouldBlock` while it still has open
/// connections.
pub fn remove_db_files(path: &Path) -> std::io::Result<()> {
    if !forget(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            format!("{} is in use", path.display()),
        ));
    }
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// `labels.skdb` → `labels.sqlite`: where the pre-DuckDB store lived.
pub fn legacy_sqlite_path(path: &Path) -> PathBuf {
    path.with_extension("sqlite")
}

/// `labels.skdb` → `labels.duckdb`: where releases before skill-db's own
/// engine kept the store.
pub fn legacy_duckdb_path(path: &Path) -> PathBuf {
    path.with_extension("duckdb")
}

/// Create `seq` if missing.
pub fn ensure_sequence(conn: &Connection, seq: &str) -> DbResult<()> {
    conn.execute_batch(&format!("CREATE SEQUENCE IF NOT EXISTS {seq} START 1"))
}

/// Advance `seq` so the next `nextval` is past `max(table.column)`.
/// Needed after importing rows that carry their own ids.
pub fn reseed_sequence(conn: &Connection, seq: &str, table: &str, column: &str) -> DbResult<()> {
    let max: Option<i64> = conn.query_row(&format!("SELECT max({column}) FROM {table}"), [], |r| r.get(0))?;
    conn.database()
        .raise_sequence(&seq.to_ascii_lowercase(), max.unwrap_or(0) + 1)
}

/// Next value of `seq` — for inserts that need the id before the row exists.
pub fn next_id(conn: &Connection, seq: &str) -> DbResult<i64> {
    conn.query_row(&format!("SELECT nextval('{seq}')"), [], |r| r.get(0))
}

/// Whether `table` exists.
pub fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.database().snapshot().table(table).is_ok()
}

/// `(name, declared type)` of `table`'s columns in declaration order.
pub fn table_columns(conn: &Connection, table: &str) -> DbResult<Vec<(String, String)>> {
    let state = conn.database().snapshot();
    let t = state.table(table)?;
    Ok(t.def
        .columns
        .iter()
        .map(|c| (c.name.clone(), c.sql_type.clone()))
        .collect())
}

/// What an import copied.
#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub source: PathBuf,
    /// `(table, rows)` per imported table.
    pub tables: Vec<(String, u64)>,
    /// Where the old file was moved, when it was.
    pub backup: Option<PathBuf>,
}

const IMPORT_LEDGER: &str = "CREATE TABLE IF NOT EXISTS _skill_import (
    source      VARCHAR PRIMARY KEY,
    imported_at BIGINT NOT NULL,
    rows        BIGINT NOT NULL
)";

/// Whether `source_name` was imported already (creating the ledger).
fn already_imported(conn: &Connection, source_name: &str) -> anyhow::Result<bool> {
    conn.execute_batch(IMPORT_LEDGER)?;
    let done: i64 = conn.query_row(
        "SELECT count(*) FROM _skill_import WHERE source = ?",
        [source_name],
        |r| r.get(0),
    )?;
    Ok(done > 0)
}

fn record_import(conn: &Connection, source_name: &str, total: u64) -> DbResult<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    conn.execute(
        "INSERT INTO _skill_import (source, imported_at, rows) VALUES (?, ?, ?)",
        crate::params![source_name, now, total as i64],
    )?;
    Ok(())
}

/// Run `body` in a transaction; commit on success, roll back on error.
fn in_transaction<T>(conn: &Connection, body: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    conn.execute_batch("BEGIN TRANSACTION")?;
    match body() {
        Ok(v) => {
            conn.execute_batch("COMMIT")?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Move `path` (and the side files with `suffixes`) to `*.bak`.
fn back_up(path: &Path, suffixes: &[&str]) -> Option<PathBuf> {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".bak");
    let backup = PathBuf::from(backup);
    let mut moved = std::fs::rename(path, &backup).is_ok();
    for suffix in suffixes {
        let mut side = path.as_os_str().to_os_string();
        side.push(suffix);
        let side = PathBuf::from(side);
        if side.exists() {
            let mut dest = backup.as_os_str().to_os_string();
            dest.push(suffix);
            moved &= std::fs::rename(&side, PathBuf::from(dest)).is_ok();
        }
    }
    moved.then_some(backup)
}

/// Copy `tables` from the SQLite database at `sqlite_path` into the
/// same-named tables of `conn`, once.
///
/// Returns `Ok(None)` when there is nothing to do (no SQLite file, or it was
/// already imported). Columns are matched by name; SQLite columns the table
/// lacks are dropped, columns the SQLite table lacks get their defaults.
/// Tables missing from the SQLite file are skipped. Everything runs in one
/// transaction: on any error — including a row-count mismatch — nothing is
/// committed and the SQLite file is left in place.
pub fn import_sqlite(conn: &Connection, sqlite_path: &Path, tables: &[&str]) -> anyhow::Result<Option<ImportReport>> {
    use anyhow::Context;
    if !sqlite_path.exists() {
        return Ok(None);
    }
    let source_name = sqlite_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if already_imported(conn, &source_name)? {
        return Ok(None);
    }
    let mut sqlite =
        sqlite_file::SqliteFile::open(sqlite_path).with_context(|| format!("open {}", sqlite_path.display()))?;
    let mut report = ImportReport {
        source: sqlite_path.to_path_buf(),
        ..Default::default()
    };
    in_transaction(conn, || {
        let mut total = 0u64;
        for &table in tables {
            let Some(n) = import_table(&mut sqlite, conn, table).with_context(|| format!("import table {table}"))?
            else {
                continue;
            };
            report.tables.push((table.to_string(), n));
            total += n;
        }
        record_import(conn, &source_name, total)?;
        Ok(())
    })?;
    drop(sqlite);
    report.backup = back_up(sqlite_path, &["-wal", "-shm"]);
    eprintln!(
        "[skill-db] imported {} from {}: {:?}",
        source_name,
        sqlite_path.display(),
        report.tables
    );
    Ok(Some(report))
}

/// Copy one table. `None` if the SQLite file has no such table.
fn import_table(sqlite: &mut sqlite_file::SqliteFile, conn: &Connection, table: &str) -> anyhow::Result<Option<u64>> {
    let Some(source) = sqlite.table(table)? else {
        return Ok(None);
    };
    let cols = table_columns(conn, table)?;
    // Where each column is in the SQLite table, if it is there.
    let shared: Vec<Option<(Kind, usize)>> = cols
        .iter()
        .map(|(name, ty)| {
            let at = (source.columns.iter()).position(|c| c.name.eq_ignore_ascii_case(name))?;
            Some((Kind::of(ty), at))
        })
        .collect();
    if shared.iter().all(Option::is_none) {
        anyhow::bail!("no columns in common");
    }
    let before: i64 = conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0))?;
    let mut values: Vec<Vec<Value>> = vec![Vec::new(); cols.len()];
    let mut n = 0u64;
    sqlite.rows(&source, &mut |row| {
        for (c, s) in shared.iter().enumerate() {
            if let Some((kind, at)) = s {
                values[c].push(kind.coerce(row.get(*at).unwrap_or(&sqlite_file::Value::Null)));
            }
        }
        n += 1;
        Ok(())
    })?;
    let columns: Vec<Option<ArrayRef>> = shared
        .iter()
        .zip(values)
        .map(|(s, vals)| s.as_ref().map(|_| values_to_array(&vals)).transpose())
        .collect::<Result<_, _>>()?;
    conn.append_columns(table, columns, n as usize)?;
    let after: i64 = conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0))?;
    if after - before != n as i64 {
        anyhow::bail!(
            "row count mismatch: read {n} from sqlite, table gained {}",
            after - before
        );
    }
    Ok(Some(n))
}

/// One column of coerced values as an Arrow array (all values share a
/// family by construction; NULLs are typed by it).
fn values_to_array(values: &[Value]) -> DbResult<ArrayRef> {
    use datafusion::arrow::array::{BinaryArray, BooleanArray, Float64Array, Int64Array, StringArray};
    use std::sync::Arc as A;
    let family = values.iter().find(|v| !matches!(v, Value::Null));
    Ok(match family {
        Some(Value::BigInt(_)) | None => A::new(
            values
                .iter()
                .map(|v| match v {
                    Value::BigInt(i) => Some(*i),
                    _ => None,
                })
                .collect::<Int64Array>(),
        ),
        Some(Value::Double(_)) => A::new(
            values
                .iter()
                .map(|v| match v {
                    Value::Double(f) => Some(*f),
                    _ => None,
                })
                .collect::<Float64Array>(),
        ),
        Some(Value::Boolean(_)) => A::new(
            values
                .iter()
                .map(|v| match v {
                    Value::Boolean(b) => Some(*b),
                    _ => None,
                })
                .collect::<BooleanArray>(),
        ),
        Some(Value::Blob(_)) => A::new(
            values
                .iter()
                .map(|v| match v {
                    Value::Blob(b) => Some(b.as_slice()),
                    _ => None,
                })
                .collect::<BinaryArray>(),
        ),
        Some(_) => A::new(
            values
                .iter()
                .map(|v| match v {
                    Value::Text(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<StringArray>(),
        ),
    })
}

/// Target column family for coercing SQLite's dynamically typed values.
#[derive(Clone, Copy)]
enum Kind {
    Int,
    Float,
    Bool,
    Text,
    Blob,
}

impl Kind {
    fn of(sql_type: &str) -> Self {
        let t = sql_type.to_ascii_uppercase();
        if t.contains("INT") {
            Self::Int
        } else if t == "DOUBLE" || t == "FLOAT" || t == "REAL" || t.starts_with("DECIMAL") {
            Self::Float
        } else if t == "BOOLEAN" {
            Self::Bool
        } else if t == "BLOB" {
            Self::Blob
        } else {
            Self::Text
        }
    }

    fn coerce(self, v: &sqlite_file::Value) -> Value {
        use sqlite_file::Value as S;
        use Value as D;
        match (self, v) {
            (_, S::Null) => D::Null,
            (Self::Int, S::Int(i)) => D::BigInt(*i),
            (Self::Int, S::Real(f)) => D::BigInt(*f as i64),
            (Self::Int, S::Text(t)) => parse_num(t).map_or(D::Null, |f| D::BigInt(f as i64)),
            (Self::Float, S::Int(i)) => D::Double(*i as f64),
            (Self::Float, S::Real(f)) => D::Double(*f),
            (Self::Float, S::Text(t)) => parse_num(t).map_or(D::Null, D::Double),
            (Self::Bool, S::Int(i)) => D::Boolean(*i != 0),
            (Self::Bool, S::Real(f)) => D::Boolean(*f != 0.0),
            (Self::Bool, S::Text(t)) => D::Boolean(matches!(t.as_slice(), b"1" | b"true" | b"TRUE")),
            (Self::Blob, S::Blob(b) | S::Text(b)) => D::Blob(b.clone()),
            (Self::Text, S::Text(t) | S::Blob(t)) => D::Text(String::from_utf8_lossy(t).into_owned()),
            (Self::Text, S::Int(i)) => D::Text(i.to_string()),
            (Self::Text, S::Real(f)) => D::Text(f.to_string()),
            (_, S::Blob(_)) | (Self::Blob, _) => D::Null,
        }
    }
}

fn parse_num(t: &[u8]) -> Option<f64> {
    std::str::from_utf8(t).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests;

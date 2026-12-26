// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn mem() -> Connection {
    open_in_memory().unwrap()
}

fn count(c: &Connection, table: &str) -> i64 {
    c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

// ── registry ─────────────────────────────────────────────────────────────────

#[test]
fn registry_shares_one_instance_per_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.skdb");
    let a = open(&path).unwrap();
    let b = open(&dir.path().join(".").join("a.skdb")).unwrap();
    a.execute_batch("CREATE TABLE t (x BIGINT); INSERT INTO t VALUES (1)")
        .unwrap();
    let n: i64 = b.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    let t = std::thread::spawn({
        let c = open(&path).unwrap();
        move || c.query_row("SELECT sum(x) FROM t", [], |r| r.get::<_, i64>(0)).unwrap()
    });
    assert_eq!(t.join().unwrap(), 1);
    // In use: the instance must not be dropped or the files removed.
    assert!(remove_db_files(&path).is_err());
    drop((a, b));
    remove_db_files(&path).unwrap();
    assert!(!path.exists());
    assert!(open_existing(&path).is_none());
}

#[test]
fn idle_instances_are_evicted_live_ones_never() {
    let dir = tempfile::tempdir().unwrap();
    let held = open(&dir.path().join("held.skdb")).unwrap();
    held.execute_batch("CREATE TABLE t (x BIGINT)").unwrap();
    for i in 0..(MAX_IDLE_INSTANCES + 6) {
        let c = open(&dir.path().join(format!("day{i}.skdb"))).unwrap();
        c.execute_batch("CREATE TABLE IF NOT EXISTS t (x BIGINT)").unwrap();
    }
    let in_dir = |reg: &HashMap<PathBuf, Entry>| reg.keys().filter(|k| k.starts_with(key(dir.path()))).count();
    assert!(in_dir(&registry()) <= MAX_IDLE_INSTANCES + 2, "idle instances capped");
    let again = open(&dir.path().join("held.skdb")).unwrap();
    again.execute_batch("INSERT INTO t VALUES (1)").unwrap();
    let n: i64 = held.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    // An evicted database reopens cleanly with its data.
    let day0 = open(&dir.path().join("day0.skdb")).unwrap();
    assert!(table_exists(&day0, "t"));
}

// ── persistence ──────────────────────────────────────────────────────────────

#[test]
fn survives_reopen_via_wal_and_via_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.skdb");
    {
        let c = open(&path).unwrap();
        ensure_sequence(&c, "s").unwrap();
        c.execute_batch(
            "CREATE TABLE t (id BIGINT PRIMARY KEY DEFAULT nextval('s'), v VARCHAR, b BLOB);
             CREATE INDEX IF NOT EXISTS t_v ON t (v);",
        )
        .unwrap();
        for v in ["a", "b", "c"] {
            c.execute("INSERT INTO t (v, b) VALUES (?, ?)", params![v, vec![1u8, 2, 3]])
                .unwrap();
        }
        c.execute("UPDATE t SET v = 'B' WHERE v = 'b'", []).unwrap();
        c.execute("DELETE FROM t WHERE v = 'a'", []).unwrap();
    }
    // Evict so the next open reads the disk (the drop checkpoints).
    assert!(forget(&path));
    {
        let c = open(&path).unwrap();
        let rows: Vec<(i64, String)> = c
            .prepare("SELECT id, v FROM t ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, vec![(2, "B".into()), (3, "c".into())]);
        // The sequence continues past what was drawn, and the index survived.
        let id: i64 = c
            .query_row("INSERT INTO t (v) VALUES ('d') RETURNING id", [], |r| r.get(0))
            .unwrap();
        assert_eq!(id, 4);
        assert!(c.execute_batch("CREATE INDEX t_v ON t (v)").is_err());
    }
    // Now without a checkpoint: kill the instance without dropping it, so
    // only the WAL has the last change.
    {
        let c = open(&path).unwrap();
        c.execute("INSERT INTO t (v) VALUES ('e')", []).unwrap();
        let db = c.database().clone();
        drop(c);
        assert!(forget(&path));
        std::mem::forget(db); // no closing checkpoint
    }
    let c = open(&path).unwrap();
    assert_eq!(count(&c, "t"), 4);
    let id: i64 = c
        .query_row("INSERT INTO t (v) VALUES ('f') RETURNING id", [], |r| r.get(0))
        .unwrap();
    assert_eq!(id, 6);
}

#[test]
fn torn_wal_tail_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torn.skdb");
    {
        let c = open(&path).unwrap();
        c.execute_batch("CREATE TABLE t (x BIGINT); INSERT INTO t VALUES (1); INSERT INTO t VALUES (2)")
            .unwrap();
        let db = c.database().clone();
        drop(c);
        assert!(forget(&path));
        std::mem::forget(db);
    }
    let wal = engine::storage::wal_path(&path, 0);
    let mut bytes = std::fs::read(&wal).unwrap();
    bytes.truncate(bytes.len() - 7); // half of the last record
    std::fs::write(&wal, &bytes).unwrap();
    let c = open(&path).unwrap();
    assert_eq!(count(&c, "t"), 1);
    c.execute("INSERT INTO t VALUES (3)", []).unwrap();
    drop(c);
    assert!(forget(&path));
    let c = open(&path).unwrap();
    let xs: Vec<i64> = c
        .prepare("SELECT x FROM t ORDER BY x")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(xs, vec![1, 3]);
}

#[test]
fn transactions_commit_and_roll_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tx.skdb");
    let c = open(&path).unwrap();
    let other = open(&path).unwrap();
    c.execute_batch("CREATE TABLE t (x BIGINT PRIMARY KEY)").unwrap();
    c.execute_batch("BEGIN TRANSACTION").unwrap();
    c.execute("INSERT INTO t VALUES (1)", []).unwrap();
    assert_eq!(count(&c, "t"), 1, "own writes visible");
    assert_eq!(count(&other, "t"), 0, "uncommitted invisible");
    c.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(&c, "t"), 0);
    c.execute_batch("BEGIN TRANSACTION").unwrap();
    c.execute("INSERT INTO t VALUES (2)", []).unwrap();
    c.execute_batch("COMMIT").unwrap();
    assert_eq!(count(&other, "t"), 1);
    // A failed statement changes nothing.
    assert!(c.execute("INSERT INTO t VALUES (3), (2)", []).is_err());
    assert_eq!(count(&c, "t"), 1);
    // A dropped connection rolls its transaction back and frees the writer.
    {
        let d = open(&path).unwrap();
        d.execute_batch("BEGIN TRANSACTION").unwrap();
        d.execute("INSERT INTO t VALUES (9)", []).unwrap();
    }
    c.execute("INSERT INTO t VALUES (4)", []).unwrap();
    assert_eq!(count(&c, "t"), 2);
}

// ── DuckDB semantics the stores rely on ──────────────────────────────────────

#[test]
fn integer_division_is_float_and_double_slash_is_integer() {
    let c = mem();
    let (a, b): (f64, i64) = c
        .query_row("SELECT 7 / 2, 7 // 2", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!((a, b), (3.5, 3));
    c.execute_batch("CREATE TABLE t (n BIGINT, d BIGINT); INSERT INTO t VALUES (1, 4)")
        .unwrap();
    let q: f64 = c
        .query_row("SELECT sum(n) / count(*) / d FROM t GROUP BY d", [], |r| r.get(0))
        .unwrap();
    assert_eq!(q, 0.25);
}

#[test]
fn placeholders_bind_in_order_and_by_number() {
    let c = mem();
    let s: String = c.query_row("SELECT ? || ?", params!["a", "b"], |r| r.get(0)).unwrap();
    assert_eq!(s, "ab");
    let s: String = c
        .query_row("SELECT ?2 || ?1 || ?2", params!["a", "b"], |r| r.get(0))
        .unwrap();
    assert_eq!(s, "bab");
    let v: (Option<i64>, f64, Vec<u8>, bool) = c
        .query_row(
            "SELECT ?, ?, ?, ?",
            params![None::<i64>, -1.5f64, vec![0u8, 255], true],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(v, (None, -1.5, vec![0, 255], true));
    let quote: String = c.query_row("SELECT ?", ["it's"], |r| r.get(0)).unwrap();
    assert_eq!(quote, "it's");
    let big: f64 = c.query_row("SELECT ?", [f64::MAX], |r| r.get(0)).unwrap();
    assert_eq!(big, f64::MAX);
    assert!(matches!(
        c.query_row("SELECT ?, ?", [1], |r| r.get::<_, i64>(0)),
        Err(Error::InvalidParameterCount(2, 1))
    ));
}

#[test]
fn insert_conflict_clauses() {
    let c = mem();
    c.execute_batch("CREATE TABLE kv (k VARCHAR PRIMARY KEY, v BIGINT, n BIGINT DEFAULT 0)")
        .unwrap();
    c.execute("INSERT INTO kv (k, v) VALUES ('a', 1), ('b', 2)", [])
        .unwrap();
    let dup = c.execute("INSERT INTO kv (k, v) VALUES ('a', 9)", []).unwrap_err();
    assert!(dup.to_string().contains("Duplicate key"), "{dup}");
    assert_eq!(
        c.execute("INSERT OR IGNORE INTO kv (k, v) VALUES ('a', 9), ('c', 3)", [])
            .unwrap(),
        1
    );
    c.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('b', 20)", [])
        .unwrap();
    c.execute(
        "INSERT INTO kv (k, v) VALUES ('c', 30), ('d', 4) ON CONFLICT (k) DO UPDATE SET v = excluded.v + v, n = n + 1",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO kv (k, v) VALUES ('d', 40) ON CONFLICT DO NOTHING", [])
        .unwrap();
    let rows: Vec<(String, i64, i64)> = c
        .prepare("SELECT k, v, n FROM kv ORDER BY k")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            ("a".into(), 1, 0),
            ("b".into(), 20, 0),
            ("c".into(), 33, 1),
            ("d".into(), 4, 0)
        ]
    );
    // Composite unique key, with a WHERE on the update.
    c.execute_batch(
        "CREATE TABLE m (src VARCHAR, ts BIGINT, val DOUBLE, UNIQUE (src, ts));
         INSERT INTO m VALUES ('x', 1, 1.0);",
    )
    .unwrap();
    c.execute(
        "INSERT INTO m VALUES ('x', 1, 5.0) ON CONFLICT (src, ts) DO UPDATE SET val = excluded.val WHERE excluded.val > 2",
        [],
    )
    .unwrap();
    let v: f64 = c.query_row("SELECT val FROM m", [], |r| r.get(0)).unwrap();
    assert_eq!(v, 5.0);
    // NULLs never conflict.
    c.execute("INSERT INTO m VALUES (NULL, 1, 0), (NULL, 1, 0)", [])
        .unwrap();
    assert_eq!(count(&c, "m"), 3);
}

#[test]
fn returning_update_from_and_delete_with_subquery() {
    let c = mem();
    ensure_sequence(&c, "t_seq").unwrap();
    c.execute_batch(
        "CREATE TABLE t (id BIGINT PRIMARY KEY DEFAULT nextval('t_seq'), name VARCHAR NOT NULL, score DOUBLE DEFAULT 0);
         CREATE TABLE bonus (name VARCHAR, extra DOUBLE);
         INSERT INTO bonus VALUES ('b', 10), ('c', 1);",
    )
    .unwrap();
    let ids: Vec<i64> = c
        .prepare("INSERT INTO t (name) VALUES ('a'), ('b'), ('c') RETURNING id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ids, vec![1, 2, 3]);
    let n = c
        .execute(
            "UPDATE t SET score = t.score + bonus.extra FROM bonus WHERE t.name = bonus.name",
            [],
        )
        .unwrap();
    assert_eq!(n, 2);
    let s: f64 = c
        .query_row("UPDATE t SET score = score * 2 WHERE id = 2 RETURNING score", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(s, 20.0);
    let gone = c
        .execute(
            "DELETE FROM t WHERE name IN (SELECT name FROM bonus WHERE extra < 5)",
            [],
        )
        .unwrap();
    assert_eq!(gone, 1);
    assert_eq!(count(&c, "t"), 2);
    assert!(c
        .execute("UPDATE t SET name = NULL", [])
        .unwrap_err()
        .to_string()
        .contains("NOT NULL"));
    // Identical assigned expressions in one UPDATE.
    c.execute("UPDATE t SET score = 0, id = id + 0 WHERE id = 2", [])
        .unwrap();
    c.execute_batch("ALTER TABLE t ADD COLUMN extra BIGINT DEFAULT 1")
        .unwrap();
    assert_eq!(c.execute("UPDATE t SET score = 1, extra = 1", []).unwrap(), 2);
    assert!(c.execute("UPDATE t SET id = 1", []).is_err(), "key stays unique");
    let none = c
        .query_row("SELECT id FROM t WHERE id = 99", [], |r| r.get::<_, i64>(0))
        .optional()
        .unwrap();
    assert_eq!(none, None);
}

#[test]
fn duckdb_functions() {
    let c = mem();
    c.execute_batch(
        "CREATE TABLE e (project VARCHAR, seen_at BIGINT, title VARCHAR);
         INSERT INTO e VALUES ('a', 1, '{\"k\":{\"n\":[\"x\",\"y\"]}}'), ('b', 5, 'not json'), ('c', 3, NULL);",
    )
    .unwrap();
    let p: String = c
        .query_row("SELECT arg_max(project, seen_at) FROM e", [], |r| r.get(0))
        .unwrap();
    assert_eq!(p, "b");
    let rows: Vec<(String, String)> = c
        .prepare("SELECT project, arg_max(title, seen_at) FROM e GROUP BY project ORDER BY project")
        .unwrap()
        .query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 3);
    let j: Option<String> = c
        .query_row(
            "SELECT json_extract_string(CASE WHEN json_valid(title) THEN title END, '$.k.n[1]') FROM e WHERE project = 'a'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(j.as_deref(), Some("y"));
    let valid: Vec<bool> = c
        .prepare("SELECT coalesce(json_valid(title), false) FROM e ORDER BY project")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(valid, vec![true, false, false]);
    // 2026-12-25 is a Friday: DuckDB dayofweek is Sunday = 0.
    let dow: i64 = c
        .query_row(
            "SELECT dayofweek(make_timestamp(? * 1000000))",
            [1_798_156_800i64],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(dow, 5);
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'main' AND table_name = ?",
            ["e"],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    let g: i64 = c.query_row("SELECT greatest(1, 3, 2)", [], |r| r.get(0)).unwrap();
    assert_eq!(g, 3);
    let i: bool = c
        .query_row("SELECT 'ABC' ILIKE 'a%' AND NOT 'ABC' LIKE 'a%'", [], |r| r.get(0))
        .unwrap();
    assert!(i);
}

#[test]
fn nulls_sort_last_like_duckdb() {
    let c = mem();
    c.execute_batch("CREATE TABLE t (x BIGINT); INSERT INTO t VALUES (1), (NULL), (2)")
        .unwrap();
    let desc: Vec<Option<i64>> = c
        .prepare("SELECT x FROM t ORDER BY x DESC")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(desc, vec![Some(2), Some(1), None]);
}

#[test]
fn rows_get_by_name_and_conversions() {
    let c = mem();
    c.execute_batch("CREATE TABLE t (i INTEGER, b BIGINT, f DOUBLE, s VARCHAR, ok BOOLEAN); INSERT INTO t VALUES (1, 2, 3.0, 's', true)")
        .unwrap();
    let mut stmt = c
        .prepare("SELECT i, b, f, s, ok, count(*) OVER () AS n FROM t")
        .unwrap();
    let mut rows = stmt.query([]).unwrap();
    let row = rows.next().unwrap().unwrap();
    let i: i64 = row.get("i").unwrap();
    let b: u32 = row.get(1).unwrap();
    let f: i64 = row.get("f").unwrap();
    let s: String = row.get("s").unwrap();
    let ok: bool = row.get("ok").unwrap();
    let n: usize = row.get("n").unwrap();
    assert_eq!((i, b, f, s.as_str(), ok, n), (1, 2, 3, "s", true, 1));
    assert!(row.get::<_, i64>("s").is_err());
    assert!(rows.next().unwrap().is_none());
    assert_eq!(stmt.column_names(), vec!["i", "b", "f", "s", "ok", "n"]);
}

#[test]
fn alter_table_add_column_fills_default() {
    let c = mem();
    c.execute_batch("CREATE TABLE t (x BIGINT); INSERT INTO t VALUES (1)")
        .unwrap();
    c.execute_batch("ALTER TABLE t ADD COLUMN IF NOT EXISTS y VARCHAR DEFAULT 'z'")
        .unwrap();
    c.execute_batch("ALTER TABLE t ADD COLUMN IF NOT EXISTS y VARCHAR DEFAULT 'z'")
        .unwrap();
    let y: String = c.query_row("SELECT y FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(y, "z");
    assert_eq!(
        table_columns(&c, "t").unwrap(),
        vec![("x".into(), "BIGINT".into()), ("y".into(), "VARCHAR".into())]
    );
}

// ── sequences & imports ──────────────────────────────────────────────────────

#[test]
fn sequences_continue_after_imported_ids() {
    let conn = mem();
    ensure_sequence(&conn, "t_seq").unwrap();
    conn.execute_batch(
        "CREATE TABLE t (id BIGINT PRIMARY KEY DEFAULT nextval('t_seq'), v VARCHAR);
         INSERT INTO t VALUES (41, 'a')",
    )
    .unwrap();
    reseed_sequence(&conn, "t_seq", "t", "id").unwrap();
    let id: i64 = conn
        .query_row("INSERT INTO t (v) VALUES ('b') RETURNING id", [], |r| r.get(0))
        .unwrap();
    assert_eq!(id, 42);
    reseed_sequence(&conn, "t_seq", "t", "id").unwrap();
    let id: i64 = conn
        .query_row("INSERT INTO t (v) VALUES ('c') RETURNING id", [], |r| r.get(0))
        .unwrap();
    assert!(id > 42);
    assert_eq!(next_id(&conn, "t_seq").unwrap(), id + 1);
}

#[test]
fn imports_sqlite_once_with_type_coercion() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("store.sqlite");
    {
        let s = rusqlite::Connection::open(&old).unwrap();
        s.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER, score REAL,
                                 name TEXT, emb BLOB, dropped TEXT, flag INTEGER);
             INSERT INTO items (ts, score, name, emb, dropped, flag)
               VALUES (1793008760123, 0.5, 'alpha', x'0000803f', 'gone', 1);
             INSERT INTO items (ts, score, name, emb, dropped, flag)
               VALUES ('1793008760999', '2', 7, NULL, NULL, 0);",
        )
        .unwrap();
    }
    let conn = open(&dir.path().join("store.skdb")).unwrap();
    conn.execute_batch(
        "CREATE TABLE items (id BIGINT PRIMARY KEY, ts BIGINT, score DOUBLE, name VARCHAR,
                             emb BLOB, flag BOOLEAN, added VARCHAR DEFAULT 'x')",
    )
    .unwrap();
    let report = import_sqlite(&conn, &old, &["items", "absent"]).unwrap().unwrap();
    assert_eq!(report.tables, vec![("items".to_string(), 2)]);
    assert!(!old.exists() && dir.path().join("store.sqlite.bak").exists());

    type Item = (i64, i64, f64, String, Option<Vec<u8>>, bool, String);
    let rows: Vec<Item> = conn
        .prepare("SELECT id, ts, score, name, emb, flag, added FROM items ORDER BY id")
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows[0],
        (
            1,
            1_793_008_760_123,
            0.5,
            "alpha".into(),
            Some(vec![0, 0, 0x80, 0x3f]),
            true,
            "x".into()
        )
    );
    assert_eq!(
        rows[1],
        (2, 1_793_008_760_999, 2.0, "7".into(), None, false, "x".into())
    );
    std::fs::copy(dir.path().join("store.sqlite.bak"), &old).unwrap();
    assert!(import_sqlite(&conn, &old, &["items"]).unwrap().is_none());
}

#[test]
fn failed_import_leaves_sqlite_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("bad.sqlite");
    {
        let s = rusqlite::Connection::open(&old).unwrap();
        s.execute_batch("CREATE TABLE t (id INTEGER, x TEXT); INSERT INTO t VALUES (1, 'a'), (1, 'b');")
            .unwrap();
    }
    let conn = mem();
    conn.execute_batch("CREATE TABLE t (id BIGINT PRIMARY KEY, x VARCHAR)")
        .unwrap();
    assert!(import_sqlite(&conn, &old, &["t"]).is_err());
    assert!(old.exists());
    assert_eq!(count(&conn, "t"), 0, "rolled back");
}

#[cfg(feature = "legacy-duckdb")]
#[test]
fn imports_legacy_duckdb_store_once() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("labels.duckdb");
    {
        let d = duckdb::Connection::open(&old).unwrap();
        d.execute_batch(
            "CREATE SEQUENCE labels_id_seq START 1;
             CREATE TABLE labels (id BIGINT PRIMARY KEY DEFAULT nextval('labels_id_seq'), text VARCHAR, \"at\" BIGINT,
                                  emb BLOB, gone VARCHAR);
             INSERT INTO labels (text, \"at\", emb, gone) VALUES ('one', 10, '\\x01\\x02'::BLOB, 'x'), ('two', 20, NULL, 'y');",
        )
        .unwrap();
    }
    let schema = StoreSchema {
        ddl: "CREATE TABLE IF NOT EXISTS labels (
                id BIGINT PRIMARY KEY DEFAULT nextval('labels_id_seq'),
                text VARCHAR NOT NULL, \"at\" BIGINT, emb BLOB, model VARCHAR DEFAULT '')",
        import_tables: &["labels"],
        sequences: &[("labels_id_seq", "labels", "id")],
    };
    let path = dir.path().join("labels.skdb");
    assert!(store_exists(&path));
    let c = open_store(&path, &schema).unwrap();
    type Label = (i64, String, i64, Option<Vec<u8>>, String);
    let rows: Vec<Label> = c
        .prepare("SELECT id, text, \"at\", emb, model FROM labels ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "one".into(), 10, Some(vec![1, 2]), String::new()),
            (2, "two".into(), 20, None, String::new())
        ]
    );
    assert!(!old.exists() && dir.path().join("labels.duckdb.bak").exists());
    let id: i64 = c
        .query_row("INSERT INTO labels (text) VALUES ('three') RETURNING id", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(id, 3, "sequence re-seeded past imported ids");
}

#[test]
fn correlated_scalar_subquery_with_order_by_limit() {
    let c = mem();
    c.execute_batch(
        "CREATE TABLE s (id BIGINT, created_at BIGINT, archived BIGINT DEFAULT 0);
         CREATE TABLE m (id BIGINT, session_id BIGINT, role VARCHAR, content VARCHAR, created_at BIGINT);
         INSERT INTO s VALUES (1, 10, 0), (2, 20, 0);
         INSERT INTO m VALUES (1, 1, 'user', 'first question', 11), (2, 1, 'user', 'second', 12), (3, 1, 'assistant', 'answer', 13);",
    )
    .unwrap();
    let rows: Vec<(i64, String, i64, i64)> = c
        .prepare(
            "SELECT s.id,
                    COALESCE(SUBSTR((SELECT content FROM m WHERE session_id = s.id AND role = 'user' ORDER BY id ASC LIMIT 1), 1, 80), '') AS preview,
                    (SELECT COUNT(*) FROM m WHERE session_id = s.id) AS n,
                    COALESCE((SELECT MAX(created_at) FROM m WHERE session_id = s.id), s.created_at) AS last_at
             FROM s WHERE COALESCE(s.archived, 0) = 0 ORDER BY s.id DESC LIMIT 300",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![(2, String::new(), 0, 20), (1, "first question".into(), 3, 13)]
    );
}

#[test]
fn checkpoint_all_leaves_an_empty_wal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ck.skdb");
    let c = open(&path).unwrap();
    c.execute_batch("CREATE TABLE t (x BIGINT); INSERT INTO t VALUES (1), (2)")
        .unwrap();
    assert!(checkpoint_all() >= 1);
    // The next generation's WAL is empty, and the data is in Parquet.
    let files: Vec<String> = std::fs::read_dir(&path)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(files.iter().any(|f| f.ends_with(".parquet")), "{files:?}");
    let wal = files.iter().find(|f| f.starts_with("wal.")).unwrap();
    assert_eq!(std::fs::metadata(path.join(wal)).unwrap().len(), 0);
    assert_eq!(count(&c, "t"), 2);
}

/// Random writes against the engine and a plain model, compared after
/// every step: chunked storage, key-index positions after deletes, key
/// changes, upserts, point lookups through the index, and WAL replay.
#[test]
fn random_writes_match_a_model() {
    use std::collections::BTreeMap;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rand.skdb");
    let c = open(&path).unwrap();
    c.execute_batch("CREATE TABLE t (id BIGINT PRIMARY KEY, k VARCHAR UNIQUE, v BIGINT)")
        .unwrap();
    let mut model: BTreeMap<i64, (String, i64)> = BTreeMap::new();
    // Deterministic xorshift.
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let dump = |c: &Connection| -> Vec<(i64, String, i64)> {
        c.prepare("SELECT id, k, v FROM t ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let expect = |m: &BTreeMap<i64, (String, i64)>| -> Vec<(i64, String, i64)> {
        m.iter().map(|(id, (k, v))| (*id, k.clone(), *v)).collect()
    };
    for step in 0..400 {
        match rnd(7) {
            // multi-row insert of fresh ids (small batches → many chunks)
            0 | 1 => {
                let base = 10_000 + step as i64 * 10;
                let n = 1 + rnd(5) as i64;
                let values: Vec<String> = (0..n)
                    .map(|j| format!("({}, 'k{}', {})", base + j, base + j, j))
                    .collect();
                c.execute(&format!("INSERT INTO t VALUES {}", values.join(",")), [])
                    .unwrap();
                for j in 0..n {
                    model.insert(base + j, (format!("k{}", base + j), j));
                }
            }
            // update a value by id
            2 => {
                if let Some(&id) = model.keys().nth(rnd(model.len().max(1) as u64) as usize) {
                    c.execute("UPDATE t SET v = v + 1 WHERE id = ?", [id]).unwrap();
                    model.get_mut(&id).unwrap().1 += 1;
                }
            }
            // delete a range
            3 => {
                if let Some(&id) = model.keys().nth(rnd(model.len().max(1) as u64) as usize) {
                    let hi = id + rnd(30) as i64;
                    c.execute("DELETE FROM t WHERE id BETWEEN ? AND ?", [id, hi]).unwrap();
                    model.retain(|&k, _| k < id || k > hi);
                }
            }
            // change a unique key, sometimes to one already taken (must fail)
            4 => {
                let ids: Vec<i64> = model.keys().copied().collect();
                if ids.len() >= 2 {
                    let a = ids[rnd(ids.len() as u64) as usize];
                    let b = ids[rnd(ids.len() as u64) as usize];
                    let target = if rnd(2) == 0 {
                        model[&b].0.clone()
                    } else {
                        format!("new{step}")
                    };
                    let r = c.execute("UPDATE t SET k = ? WHERE id = ?", params![target.clone(), a]);
                    if a != b && model.values().any(|(k, _)| *k == target) {
                        assert!(r.is_err(), "step {step}: duplicate key accepted");
                    } else {
                        r.unwrap();
                        model.get_mut(&a).unwrap().0 = target;
                    }
                }
            }
            // upsert
            5 => {
                if let Some(&id) = model.keys().nth(rnd(model.len().max(1) as u64) as usize) {
                    c.execute(
                        "INSERT INTO t (id, k, v) VALUES (?, ?, 0) ON CONFLICT (id) DO UPDATE SET v = t.v * 2",
                        params![id, model[&id].0.clone()],
                    )
                    .unwrap();
                    model.get_mut(&id).unwrap().1 *= 2;
                }
            }
            // INSERT OR REPLACE an existing id
            _ => {
                if let Some(&id) = model.keys().nth(rnd(model.len().max(1) as u64) as usize) {
                    let k = model[&id].0.clone();
                    c.execute("INSERT OR REPLACE INTO t VALUES (?, ?, ?)", params![id, k.clone(), 7])
                        .unwrap();
                    model.insert(id, (k, 7));
                }
            }
        }
        if step % 25 == 0 {
            assert_eq!(dump(&c), expect(&model), "after step {step}");
        }
        // Point lookups go through the key index; check a few.
        if let Some((&id, (k, v))) = model.iter().nth(rnd(model.len().max(1) as u64) as usize) {
            let got: (String, i64) = c
                .query_row("SELECT k, v FROM t WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap();
            assert_eq!(&got, &(k.clone(), *v), "lookup id {id} at step {step}");
            let by_k: i64 = c
                .query_row("SELECT id FROM t WHERE k = ?", [k.as_str()], |r| r.get(0))
                .unwrap();
            assert_eq!(by_k, id, "lookup k {k} at step {step}");
        }
        assert!(c
            .query_row("SELECT id FROM t WHERE id = ?", [-1i64], |r| r.get::<_, i64>(0))
            .optional()
            .unwrap()
            .is_none());
    }
    assert_eq!(dump(&c), expect(&model));
    // Replay: reopen from the WAL alone.
    let db = c.database().clone();
    drop(c);
    assert!(forget(&path));
    std::mem::forget(db);
    let c = open(&path).unwrap();
    assert_eq!(dump(&c), expect(&model), "after WAL replay");
    let chunks = c.database().snapshot().table("t").unwrap().batches.len();
    assert!(chunks >= 1, "{chunks}");
}

#[test]
#[ignore = "debug: prints the plan of a point query"]
fn explain_point_query() {
    let c = mem();
    c.execute_batch("CREATE TABLE ev (id BIGINT PRIMARY KEY, title VARCHAR); INSERT INTO ev VALUES (1, 'a'), (2, 'b')")
        .unwrap();
    let mut s = c.prepare("EXPLAIN SELECT title FROM ev WHERE id = 2").unwrap();
    let mut rows = s.query([]).unwrap();
    while let Some(r) = rows.next().unwrap() {
        println!("{}\n{}", r.get::<_, String>(0).unwrap(), r.get::<_, String>(1).unwrap());
    }
}

/// Point queries answered from the key index give what DataFusion gives —
/// each run as written (fast path) and with `AND 1 = 1` (DataFusion) — and
/// shapes the fast path does not take still answer correctly.
#[test]
fn point_query_fast_path_matches_datafusion() {
    let c = mem();
    c.execute_batch(
        "CREATE TABLE t (id BIGINT PRIMARY KEY, code VARCHAR UNIQUE, v DOUBLE, note VARCHAR);
         INSERT INTO t VALUES (1, 'a', 1.5, NULL), (2, 'b', 2.5, 'two'), (3, 'c', NULL, 'three');",
    )
    .unwrap();
    let rows = |sql: &str, p: &[&dyn ToSql]| -> Vec<Vec<String>> {
        let mut s = c.prepare(sql).unwrap();
        let n = {
            let mut r = s.query(p).unwrap();
            let mut out = Vec::new();
            while let Some(row) = r.next().unwrap() {
                out.push(
                    (0..row.column_count())
                        .map(|i| format!("{}={:?}", row.column_name(i).unwrap(), row.get_ref(i).unwrap()))
                        .collect::<Vec<_>>(),
                );
            }
            out
        };
        n
    };
    for (sql, p) in [
        ("SELECT * FROM t WHERE id = ?", params![2i64]),
        ("SELECT note, v FROM t WHERE id = ?", params![1i64]),
        ("SELECT t.note AS n FROM t WHERE t.id = ?", params![3i64]),
        ("SELECT x.v FROM t AS x WHERE x.code = ?", params!["b"]),
        ("SELECT id FROM t WHERE code = ?", params!["zz"]),
        ("SELECT id FROM t WHERE id = ?", params!["3"]),
        ("SELECT id FROM t WHERE ? = id", params![1i64]),
        ("SELECT id FROM t WHERE id = ?", params![None::<i64>]),
    ] {
        let fast = rows(sql, p);
        let slow = rows(&format!("{sql} AND 1 = 1"), p);
        assert_eq!(fast, slow, "{sql}");
    }
    // Not point queries: must still be right (DataFusion answers).
    let n: i64 = c
        .query_row("SELECT count(*) FROM t WHERE id = ?", [2i64], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
    let v: f64 = c
        .query_row("SELECT v * 2 FROM t WHERE id = ?", [2i64], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 5.0);
    let ids: Vec<i64> = c
        .prepare("SELECT id FROM t WHERE id = 2 OR id = 3 ORDER BY id DESC")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ids, vec![3, 2]);
    // Inside a transaction the fast path sees the transaction's rows.
    c.execute_batch("BEGIN TRANSACTION").unwrap();
    c.execute("UPDATE t SET note = 'changed' WHERE id = 1", []).unwrap();
    let note: String = c
        .query_row("SELECT note FROM t WHERE id = ?", [1i64], |r| r.get(0))
        .unwrap();
    assert_eq!(note, "changed");
    c.execute_batch("ROLLBACK").unwrap();
    let note: Option<String> = c
        .query_row("SELECT note FROM t WHERE id = ?", [1i64], |r| r.get(0))
        .unwrap();
    assert_eq!(note, None);
}

/// DELETE by key (key index) deletes what DELETE by an equivalent
/// condition (DataFusion) deletes; RETURNING and change counts agree.
#[test]
fn delete_by_key_matches_scan() {
    let setup = |c: &Connection| {
        c.execute_batch(
            "CREATE TABLE t (id BIGINT PRIMARY KEY, code VARCHAR UNIQUE, v BIGINT);
             INSERT INTO t SELECT i, 'c' || i, i * 10 FROM range(1, 50) r(i);",
        )
        .unwrap();
    };
    let (a, b) = (mem(), mem());
    setup(&a);
    setup(&b);
    let ids = |c: &Connection| -> Vec<i64> {
        c.prepare("SELECT id FROM t ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    for (fast, slow, p) in [
        (
            "DELETE FROM t WHERE id = ?",
            "DELETE FROM t WHERE id = ? AND 1 = 1",
            params![7i64],
        ),
        (
            "DELETE FROM t WHERE code = ?",
            "DELETE FROM t WHERE code = ? AND 1 = 1",
            params!["c9"],
        ),
        (
            "DELETE FROM t AS x WHERE x.id = ?",
            "DELETE FROM t AS x WHERE x.id = ? AND 1 = 1",
            params![3i64],
        ),
        (
            "DELETE FROM t WHERE ? = id",
            "DELETE FROM t WHERE ? = id AND 1 = 1",
            params![40i64],
        ),
        (
            "DELETE FROM t WHERE id = ?",
            "DELETE FROM t WHERE id = ? AND 1 = 1",
            params![999i64],
        ),
        (
            "DELETE FROM t WHERE id = ?",
            "DELETE FROM t WHERE id = ? AND 1 = 1",
            params![None::<i64>],
        ),
    ] {
        assert_eq!(a.execute(fast, p).unwrap(), b.execute(slow, p).unwrap(), "{fast}");
        assert_eq!(ids(&a), ids(&b), "{fast}");
    }
    let got: Vec<i64> = a
        .prepare("DELETE FROM t WHERE id = ? RETURNING v")
        .unwrap()
        .query_map([20i64], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(got, vec![200]);
    // A later lookup finds the shifted rows.
    let v: i64 = a
        .query_row("SELECT v FROM t WHERE id = ?", [45i64], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 450);
}

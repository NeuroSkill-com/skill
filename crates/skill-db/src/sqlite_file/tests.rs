//! The reader against SQLite itself (rusqlite, only here): every row of
//! files made to have each part of the format.
#![allow(clippy::unwrap_used)]

use super::*;

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Every row of `table` in `path`, as SQLite reads it, rowid order.
fn by_sqlite(path: &Path, table: &str) -> Vec<Vec<Value>> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut stmt = c
        .prepare(&format!("SELECT * FROM {} ORDER BY rowid", quoted(table)))
        .unwrap();
    let n = stmt.column_count();
    let rows = stmt
        .query_map([], |r| {
            Ok((0..n)
                .map(|i| match r.get_ref(i).unwrap() {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(i) => Value::Int(i),
                    rusqlite::types::ValueRef::Real(f) => Value::Real(f),
                    rusqlite::types::ValueRef::Text(t) => Value::Text(t.to_vec()),
                    rusqlite::types::ValueRef::Blob(b) => Value::Blob(b.to_vec()),
                })
                .collect())
        })
        .unwrap();
    rows.map(Result::unwrap).collect()
}

/// The same, as [`SqliteFile`] reads it; and its columns' names.
fn by_reader(path: &Path, table: &str) -> (Vec<String>, Vec<Vec<Value>>) {
    let mut f = SqliteFile::open(path).unwrap();
    let t = f.table(table).unwrap().expect("table");
    let mut rows = vec![];
    f.rows(&t, &mut |r| {
        rows.push(r);
        Ok(())
    })
    .unwrap();
    (t.columns.iter().map(|c| c.name.clone()).collect(), rows)
}

fn names_by_sqlite(path: &Path, table: &str) -> Vec<String> {
    let c = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut stmt = c.prepare(&format!("PRAGMA table_info({})", quoted(table))).unwrap();
    stmt.query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn same(path: &Path, table: &str) -> usize {
    let (names, rows) = by_reader(path, table);
    assert_eq!(names, names_by_sqlite(path, table), "{table}'s columns");
    let want = by_sqlite(path, table);
    assert_eq!(rows.len(), want.len(), "{table}'s rows");
    for (i, (a, b)) in rows.iter().zip(&want).enumerate() {
        assert_eq!(a, b, "{table} row {i}");
    }
    rows.len()
}

/// A pseudo-random stream (no dependency for it).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn every_kind_of_value_and_page_is_read_as_sqlite_reads_it() {
    for page_size in [512, 4096, 65536] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(&format!(
            "PRAGMA page_size = {page_size};
             CREATE TABLE \"odd \"\"name\"\"\" (
                 id INTEGER PRIMARY KEY,   -- the rowid
                 [n] INT NOT NULL DEFAULT 0,
                 `f` REAL,
                 t TEXT COLLATE NOCASE,
                 b BLOB, /* a comment, (with parens) */
                 v VARCHAR(20) DEFAULT 'x,y',
                 CHECK (n IS NOT NULL)
             );"
        ))
        .unwrap();
        let mut rng = Rng(page_size as u64);
        c.execute_batch("BEGIN").unwrap();
        for i in 0..3000i64 {
            let r = rng.next();
            // Integers of every stored width; blobs and text from none to
            // several pages (overflow chains).
            let n: i64 = match r % 8 {
                0 => 0,
                1 => 1,
                2 => -((r >> 8) as i64 % 128),
                3 => (r >> 8) as i64 % 40000 - 20000,
                4 => (r >> 8) as i64 % (1 << 40),
                5 => i64::MIN + (r % 7) as i64,
                6 => i64::MAX - (r % 7) as i64,
                _ => (r as i64) >> 3,
            };
            let len = match r % 5 {
                0 => 0,
                1 => (r >> 16) as usize % 50,
                2 => (r >> 16) as usize % 600,
                3 => (r >> 16) as usize % (3 * page_size),
                _ => (r >> 16) as usize % 70_000,
            };
            let blob: Vec<u8> = (0..len).map(|k| (k as u64 ^ r) as u8).collect();
            let text: String = (0..len / 3)
                .map(|k| ['a', 'é', '中', '🧠'][(k + i as usize) % 4])
                .collect();
            // (whole ones too: SQLite keeps those as integers)
            let f = match r % 11 {
                0 => None,
                1..=3 => Some(((r >> 20) % 1000) as f64 - 500.0),
                _ => Some((r as f64) / 7.0 - 1e9),
            };
            c.execute(
                "INSERT INTO \"odd \"\"name\"\"\" (n, f, t, b) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![n, f, if r % 13 == 0 { None } else { Some(text) }, blob],
            )
            .unwrap();
        }
        c.execute_batch("COMMIT; DELETE FROM \"odd \"\"name\"\"\" WHERE id % 7 = 0;")
            .unwrap();
        // A column added after rows were written: theirs read as its default.
        c.execute_batch(
            "ALTER TABLE \"odd \"\"name\"\"\" ADD COLUMN later INTEGER DEFAULT -42;
             ALTER TABLE \"odd \"\"name\"\"\" ADD COLUMN later_text TEXT DEFAULT 'it''s';
             ALTER TABLE \"odd \"\"name\"\"\" ADD COLUMN later_null REAL;
             ALTER TABLE \"odd \"\"name\"\"\" ADD COLUMN later_real DOUBLE PRECISION DEFAULT 3;
             INSERT INTO \"odd \"\"name\"\"\" (n, later) VALUES (5, 6);",
        )
        .unwrap();
        drop(c);
        let n = same(&path, "odd \"name\"");
        assert!(n > 2500, "{n} rows");
    }
}

#[test]
fn a_table_level_key_and_a_plain_rowid_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("k.sqlite");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "CREATE TABLE a (x INTEGER, y TEXT CHECK (CAST(y AS TEXT) <> 'no') DEFAULT 'd', PRIMARY KEY (x));
         CREATE TABLE b (x INTEGER PRIMARY KEY DESC, y TEXT);
         CREATE TABLE c (x INT PRIMARY KEY, y TEXT);
         CREATE TABLE d (y TEXT, z);
         CREATE INDEX d_y ON d (y);
         INSERT INTO a VALUES (10, 'p'), (-3, 'q');
         INSERT INTO b VALUES (7, 'r');
         INSERT INTO c VALUES (8, 's');
         INSERT INTO d VALUES ('t', 1.5), ('u', NULL);",
    )
    .unwrap();
    drop(c);
    for t in ["a", "b", "c", "d"] {
        same(&path, t);
    }
    assert!(SqliteFile::open(&path).unwrap().table("none").unwrap().is_none());
}

#[test]
fn the_logs_committed_writes_are_read_and_its_unfinished_ones_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.sqlite");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
         CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);",
    )
    .unwrap();
    for i in 0..2000 {
        c.execute(
            "INSERT INTO t (v) VALUES (?1)",
            [format!("row {i} {}", "z".repeat(i % 300))],
        )
        .unwrap();
    }
    c.execute_batch("UPDATE t SET v = 'changed' WHERE id % 10 = 0; DELETE FROM t WHERE id % 9 = 0;")
        .unwrap();
    // A copy taken while the writes are only in the log (as a store is
    // left when the app is killed).
    let copy = dir.path().join("copy.sqlite");
    std::fs::copy(&path, &copy).unwrap();
    let wal = std::fs::read(dir.path().join("w.sqlite-wal")).unwrap();
    assert!(wal.len() > 100_000, "the writes are in the log");
    std::fs::write(dir.path().join("copy.sqlite-wal"), &wal).unwrap();
    assert_eq!(same(&copy, "t"), 2000 - 2000 / 9);

    // A transaction cut short (frames with no commit after them): not read.
    let mut torn = wal.clone();
    let page = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize;
    let last = torn.len() - (24 + page);
    torn[last + 4..last + 8].copy_from_slice(&0u32.to_be_bytes());
    let cut = dir.path().join("cut.sqlite");
    std::fs::copy(&path, &cut).unwrap();
    std::fs::write(dir.path().join("cut.sqlite-wal"), &torn).unwrap();
    let (_, rows) = by_reader(&cut, "t");
    assert!(!rows.is_empty());
    // (it reads as SQLite reads the same files)
    same(&cut, "t");
    drop(c);
}

/// A copy of each old store in `~/.skill` (or `SKILL_IMPORT_FIXTURE`),
/// every table read both ways.
#[test]
#[ignore = "reads a copy of the stores of this machine's ~/.skill"]
fn the_old_stores_of_this_machine_are_read_as_sqlite_reads_them() {
    let home = std::env::var_os("SKILL_IMPORT_FIXTURE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs_home().join(".skill"));
    let tmp = tempfile::tempdir().unwrap();
    let mut files = vec![];
    for dir in std::iter::once(home.clone()).chain(
        std::fs::read_dir(&home)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir()),
    ) {
        for e in std::fs::read_dir(&dir).unwrap().filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".sqlite") || name.ends_with(".sqlite.bak") {
                // (copied with its log, under a name of its own)
                let to = tmp.path().join(format!("{}-{name}.sqlite", files.len()));
                std::fs::copy(e.path(), &to).unwrap();
                let wal = dir.join(format!("{name}-wal"));
                if wal.exists() {
                    std::fs::copy(&wal, format!("{}-wal", to.display())).unwrap();
                }
                files.push((e.path(), to));
            }
        }
    }
    assert!(!files.is_empty(), "no stores in {}", home.display());
    for (from, path) in files {
        let c = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let tables: Vec<(String, String)> = c
            .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%'")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        drop(c);
        for (t, sql) in tables {
            // (a full-text index's own tables: refused, not misread)
            if sql.to_ascii_uppercase().contains("WITHOUT ROWID") {
                assert!(SqliteFile::open(&path).unwrap().table(&t).is_err(), "{t}");
                continue;
            }
            let n = same(&path, &t);
            eprintln!("{} {t}: {n} rows alike", from.display());
        }
    }
}

fn dirs_home() -> std::path::PathBuf {
    std::env::var_os("HOME").map(Into::into).unwrap()
}

/// Everything the reader can do with the store at `path`, as the import
/// does it: open, find each table, read every row. An error is fine; a
/// panic is not (at the engine's start it would stop the engine).
fn read_all(path: &Path) -> anyhow::Result<usize> {
    let mut f = SqliteFile::open(path)?;
    let mut n = 0;
    for t in ["t", "big", "missing"] {
        if let Some(tab) = f.table(t)? {
            f.rows(&tab, &mut |_| {
                n += 1;
                Ok(())
            })?;
        }
    }
    Ok(n)
}

#[test]
fn a_damaged_store_is_an_error_never_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.sqlite");
    let c = rusqlite::Connection::open(&good).unwrap();
    c.execute_batch(
        "PRAGMA page_size = 512; PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
         CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT, r REAL DEFAULT 1);
         CREATE TABLE big (b BLOB);",
    )
    .unwrap();
    for i in 0..300 {
        c.execute("INSERT INTO t (v) VALUES (?1)", [format!("{i} {}", "x".repeat(i % 90))])
            .unwrap();
        if i == 150 {
            // (the first half into the main file; the rest only in the log)
            c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        }
    }
    for i in 0..6 {
        c.execute("INSERT INTO big VALUES (?1)", [vec![i as u8; 3000 + 700 * i]])
            .unwrap();
    }
    std::fs::copy(&good, dir.path().join("main.bin")).unwrap();
    let main = std::fs::read(dir.path().join("main.bin")).unwrap();
    let wal = std::fs::read(dir.path().join("good.sqlite-wal")).unwrap();
    drop(c);
    assert!(main.len() > 2048 && wal.len() > 4096);

    let case = dir.path().join("case.sqlite");
    let case_wal = dir.path().join("case.sqlite-wal");
    let run = |m: &[u8], w: Option<&[u8]>| {
        std::fs::write(&case, m).unwrap();
        match w {
            Some(w) => std::fs::write(&case_wal, w).unwrap(),
            None => {
                let _ = std::fs::remove_file(&case_wal);
            }
        }
        let r = std::panic::catch_unwind(|| read_all(&case));
        assert!(
            r.is_ok(),
            "panicked: main {} bytes, log {:?}",
            m.len(),
            w.map(<[u8]>::len)
        );
    };
    // (the good one reads)
    run(&main, Some(&wal));
    assert!(read_all(&case).unwrap() > 300);

    let mut rng = Rng(0x5eed);
    // Cut short anywhere, the main file and the log.
    for cut in (0..main.len()).step_by(37) {
        run(&main[..cut], Some(&wal));
        run(&main[..cut], None);
    }
    for cut in (0..wal.len()).step_by(41) {
        run(&main, Some(&wal[..cut]));
    }
    // Bytes changed: one at a time anywhere, and bursts.
    for _ in 0..3000 {
        let mut m = main.clone();
        let mut w = wal.clone();
        let flips = 1 + (rng.next() % 8) as usize;
        for _ in 0..flips {
            let r = rng.next();
            let in_log = r % 2 == 0;
            let buf = if in_log { &mut w } else { &mut m };
            let at = (r >> 8) as usize % buf.len();
            buf[at] = match r % 5 {
                0 => 0,
                1 => 0xff,
                _ => (r >> 32) as u8,
            };
        }
        run(&m, Some(&w));
    }
    // A header's page size, reserved bytes, page count and encoding set to
    // every value of a byte.
    for at in [16usize, 17, 20, 28, 31, 56, 59, 100, 103, 105] {
        for v in 0..=255u8 {
            let mut m = main.clone();
            m[at] = v;
            run(&m, None);
        }
    }
}

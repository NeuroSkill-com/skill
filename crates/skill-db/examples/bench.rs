// SPDX-License-Identifier: GPL-3.0-only
//! Hot-path timings of the store engine: single-row inserts (one durable
//! commit each, like EEG epochs and activity rows), point lookups and updates
//! on a 100k-row table, an aggregate, and reopen (checkpoint load + WAL
//! replay).
//!
//!     cargo run --release -p skill-db --example bench

use std::time::Instant;

use skill_db::params;

fn time<T>(label: &str, n: usize, mut f: impl FnMut(usize) -> T) {
    let t = Instant::now();
    for i in 0..n {
        std::hint::black_box(f(i));
    }
    let per = t.elapsed().as_secs_f64() / n as f64;
    println!("{label:<44} {:>9.1} µs/op  ({n} ops)", per * 1e6);
}

fn main() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.skdb");
    let c = skill_db::open(&path).unwrap();
    skill_db::ensure_sequence(&c, "ev_seq").unwrap();
    c.execute_batch(
        "CREATE TABLE ev (id BIGINT PRIMARY KEY DEFAULT nextval('ev_seq'), at BIGINT NOT NULL,
                          app VARCHAR NOT NULL DEFAULT '', title VARCHAR DEFAULT '', secs DOUBLE DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ev_at ON ev (at);
         CREATE TABLE eeg (ts BIGINT PRIMARY KEY, metrics VARCHAR);",
    )
    .unwrap();

    time("INSERT single row (durable commit)", 2_000, |i| {
        c.execute(
            "INSERT INTO ev (at, app, title) VALUES (?, ?, ?)",
            params![i as i64, "code", format!("window {i}")],
        )
        .unwrap()
    });
    time("INSERT OR REPLACE keyed row", 2_000, |i| {
        c.execute(
            "INSERT OR REPLACE INTO eeg (ts, metrics) VALUES (?1, ?2)",
            params![(i % 1500) as i64, "{\"alpha\":1.0}"],
        )
        .unwrap()
    });

    // Bulk-fill to 100k rows in one transaction.
    c.execute_batch("BEGIN TRANSACTION").unwrap();
    let t = Instant::now();
    for chunk in 0..98 {
        let values: Vec<String> = (0..1000)
            .map(|j| format!("({}, 'app{}', 'title {}')", 10_000 + chunk * 1000 + j, j % 20, j))
            .collect();
        c.execute(
            &format!("INSERT INTO ev (at, app, title) VALUES {}", values.join(",")),
            [],
        )
        .unwrap();
    }
    c.execute_batch("COMMIT").unwrap();
    println!(
        "{:<44} {:>9.1} ms total",
        "bulk INSERT 98k rows (1k-row statements, 1 tx)",
        t.elapsed().as_secs_f64() * 1e3
    );

    time("SELECT by primary key (100k rows)", 500, |i| {
        c.query_row(
            "SELECT title FROM ev WHERE id = ?",
            [(i * 37 % 100_000) as i64 + 1],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    });
    time("SELECT range + ORDER BY + LIMIT 50", 200, |i| {
        let mut s = c
            .prepare_cached("SELECT id, title FROM ev WHERE at >= ? ORDER BY at DESC LIMIT 50")
            .unwrap();
        s.query_map([(i * 100) as i64], |r| r.get::<_, i64>(0)).unwrap().count()
    });
    time("GROUP BY app, sum/avg (100k rows)", 100, |_| {
        let mut s = c
            .prepare_cached("SELECT app, count(*), avg(secs), max(at) FROM ev GROUP BY app ORDER BY 2 DESC")
            .unwrap();
        s.query_map([], |r| r.get::<_, String>(0)).unwrap().count()
    });
    time("UPDATE one row by id (100k rows)", 300, |i| {
        c.execute(
            "UPDATE ev SET secs = ? WHERE id = ?",
            params![i as f64, (i * 13 % 100_000) as i64 + 1],
        )
        .unwrap()
    });
    time("DELETE one row by id (100k rows)", 100, |i| {
        c.execute("DELETE FROM ev WHERE id = ?", [(i * 101 % 100_000) as i64 + 1])
            .unwrap()
    });

    drop(c);
    // The last connection gone: forgetting the instance checkpoints it.
    assert!(skill_db::forget(&path));
    let t = Instant::now();
    let c = skill_db::open(&path).unwrap();
    let n: i64 = c.query_row("SELECT count(*) FROM ev", [], |r| r.get(0)).unwrap();
    println!(
        "{:<44} {:>9.1} ms  ({n} rows)",
        "reopen (checkpoint load)",
        t.elapsed().as_secs_f64() * 1e3
    );
    let size: u64 = std::fs::read_dir(&path)
        .unwrap()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum();
    println!("{:<44} {:>9.1} MB", "on disk", size as f64 / 1e6);
}

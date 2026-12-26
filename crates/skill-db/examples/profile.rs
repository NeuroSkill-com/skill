// SPDX-License-Identifier: GPL-3.0-only
//! Where a point query's time goes: parse, bind + rewrite, context,
//! plan + execute — each stage timed on its own over a 100k-row table.
//!
//!     cargo run --release -p skill-db --example profile

use std::time::Instant;

use datafusion::common::ScalarValue;
use skill_db::engine::sql;

fn main() {
    let c = skill_db::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE ev (id BIGINT PRIMARY KEY, at BIGINT, title VARCHAR)")
        .unwrap();
    c.execute_batch("BEGIN TRANSACTION").unwrap();
    for chunk in 0..100 {
        let values: Vec<String> = (0..1000)
            .map(|j| {
                let id = chunk * 1000 + j;
                format!("({id}, {id}, 'title {id}')")
            })
            .collect();
        c.execute(&format!("INSERT INTO ev VALUES {}", values.join(",")), [])
            .unwrap();
    }
    c.execute_batch("COMMIT").unwrap();
    let db = c.database_for_profiling();

    let sql_text = "SELECT title FROM ev WHERE id = ?";
    let n = 300;
    let (mut parse, mut bind, mut snap_t, mut text_t, mut ctx_t, mut exec) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let t_all = Instant::now();
    for i in 0..n {
        let t = Instant::now();
        let stmts = db.parse(sql_text).unwrap();
        parse += t.elapsed().as_secs_f64();

        let t = Instant::now();
        let mut stmt = stmts[0].clone();
        sql::bind(&mut stmt, &[ScalarValue::Int64(Some((i * 331 % 100_000) as i64))]).unwrap();
        sql::rewrite(&mut stmt);
        bind += t.elapsed().as_secs_f64();

        let t = Instant::now();
        let state = db.snapshot();
        snap_t += t.elapsed().as_secs_f64();
        let t = Instant::now();
        let text = stmt.to_string();
        text_t += t.elapsed().as_secs_f64();
        let t = Instant::now();
        let ctx = db.context(&state, &text, None).unwrap();
        ctx_t += t.elapsed().as_secs_f64();

        let t = Instant::now();
        let out = db.query(&ctx, stmt).unwrap().batches;
        exec += t.elapsed().as_secs_f64();
        assert_eq!(out.iter().map(|b| b.num_rows()).sum::<usize>(), 1);
    }
    let total = t_all.elapsed().as_secs_f64();
    let us = |s: f64| s / n as f64 * 1e6;
    println!("point query, {n} runs, µs each:");
    for (k, v) in [
        ("parse (cached)", parse),
        ("bind+rewrite", bind),
        ("snapshot", snap_t),
        ("stmt.to_string", text_t),
        ("context", ctx_t),
        ("plan+execute", exec),
    ] {
        println!("  {k:<16} {:>8.1}  ({:>4.1}%)", us(v), v / total * 100.0);
    }
    println!("  {:<16} {:>8.1}", "total", us(total));

    // context() alone, many times in a row.
    let state = db.snapshot();
    let t = Instant::now();
    for _ in 0..10_000 {
        std::hint::black_box(db.context(&state, "", None).unwrap());
    }
    println!(
        "  context() alone {:>8.2} µs",
        t.elapsed().as_secs_f64() / 10_000.0 * 1e6
    );
    // A point query end to end through the public API (fast path).
    let t = Instant::now();
    for i in 0..2_000 {
        let s: String = c
            .query_row("SELECT title FROM ev WHERE id = ?", [(i * 331 % 100_000) as i64], |r| {
                r.get(0)
            })
            .unwrap();
        std::hint::black_box(s);
    }
    println!(
        "  point query (API, fast path) {:>8.2} µs",
        t.elapsed().as_secs_f64() / 2_000.0 * 1e6
    );
}

// SPDX-License-Identifier: GPL-3.0-only
//! Import a copy of a real `~/.skill`'s DuckDB stores into skill-db and check
//! every row came across, value for value.
//!
//! ```sh
//! F=/tmp/skill-duck-import; rm -rf $F; mkdir -p $F/src $F/run; cd ~/.skill
//! for f in *.duckdb *.duckdb.wal 20*/eeg.duckdb 20*/eeg.duckdb.wal; do
//!   [ -e "$f" ] && for d in src run; do mkdir -p "$F/$d/$(dirname $f)"; cp "$f" "$F/$d/$f"; done
//! done
//! SKILL_DUCK_FIXTURE=$F cargo test -p skill-data --features legacy-duckdb --test it import_real_duckdb:: -- --ignored --nocapture
//! ```
//!
//! `src/` is read as is (read-only, the expected rows); `run/` is opened
//! through each store, which imports its `.duckdb` and renames it to
//! `.duckdb.bak`. Rows are compared over the columns both sides have, as
//! sorted multisets of canonical strings (ints as integers, floats exactly,
//! blobs as hex), so a changed, lost or duplicated row is reported.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;

fn canon_duck(v: duckdb::types::Value) -> String {
    use duckdb::types::Value as V;
    match v {
        V::Null => "∅".into(),
        V::Boolean(b) => i128::from(b).to_string(),
        V::TinyInt(i) => i.to_string(),
        V::SmallInt(i) => i.to_string(),
        V::Int(i) => i.to_string(),
        V::BigInt(i) => i.to_string(),
        V::HugeInt(i) => i.to_string(),
        V::UTinyInt(i) => i.to_string(),
        V::USmallInt(i) => i.to_string(),
        V::UInt(i) => i.to_string(),
        V::UBigInt(i) => i.to_string(),
        V::Float(f) => format!("{:?}", f64::from(f)),
        V::Double(f) => format!("{f:?}"),
        V::Text(s) => format!("'{s}"),
        V::Blob(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
        other => format!("{other:?}"),
    }
}

fn canon_skill(v: skill_data::duck::Value) -> String {
    use skill_data::duck::Value as V;
    match v {
        V::Null => "∅".into(),
        V::Boolean(b) => i128::from(b).to_string(),
        V::TinyInt(i) => i.to_string(),
        V::SmallInt(i) => i.to_string(),
        V::Int(i) => i.to_string(),
        V::BigInt(i) => i.to_string(),
        V::UTinyInt(i) => i.to_string(),
        V::USmallInt(i) => i.to_string(),
        V::UInt(i) => i.to_string(),
        V::UBigInt(i) => i.to_string(),
        V::Float(f) => format!("{:?}", f64::from(f)),
        V::Double(f) => format!("{f:?}"),
        V::Text(s) => format!("'{s}"),
        V::Blob(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
    }
}

fn quote(c: &str) -> String {
    format!("\"{}\"", c.replace('"', "\"\""))
}

/// Tables of a DuckDB file and their columns.
fn duck_tables(conn: &duckdb::Connection) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut stmt = conn
        .prepare(
            "SELECT table_name, column_name FROM information_schema.columns
             WHERE table_schema = 'main' ORDER BY table_name, ordinal_position",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    for row in rows {
        let (t, c) = row.unwrap();
        out.entry(t).or_default().push(c);
    }
    out
}

fn duck_rows(conn: &duckdb::Connection, table: &str, cols: &[String]) -> Vec<String> {
    let list = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
    let mut stmt = conn.prepare(&format!("SELECT {list} FROM {}", quote(table))).unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut out = Vec::new();
    while let Some(r) = rows.next().unwrap() {
        out.push(
            (0..cols.len())
                .map(|i| canon_duck(r.get::<_, duckdb::types::Value>(i).unwrap()))
                .collect::<Vec<_>>()
                .join("|"),
        );
    }
    out.sort();
    out
}

fn skill_rows(conn: &skill_data::duck::Connection, table: &str, cols: &[String]) -> Vec<String> {
    let list = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
    let mut stmt = conn.prepare(&format!("SELECT {list} FROM {}", quote(table))).unwrap();
    let mut out: Vec<String> = stmt
        .query_map([], |r| {
            Ok((0..cols.len())
                .map(|i| canon_skill(r.get_ref(i).unwrap()))
                .collect::<Vec<_>>()
                .join("|"))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    out.sort();
    out
}

/// Compare every table of the pristine `src` DuckDB file with the imported
/// store. Returns (tables, rows) checked.
fn check(src: &Path, conn: &skill_data::duck::Connection, label: &str) -> (usize, usize) {
    let duck = duckdb::Connection::open_with_flags(
        src,
        duckdb::Config::default()
            .access_mode(duckdb::AccessMode::ReadOnly)
            .unwrap(),
    )
    .unwrap();
    let (mut tables, mut rows) = (0, 0);
    for (table, cols) in duck_tables(&duck) {
        if table.starts_with('_') {
            continue;
        }
        let Ok(new_cols) = skill_data::duck::table_columns(conn, &table) else {
            let n: i64 = duck
                .query_row(&format!("SELECT count(*) FROM {}", quote(&table)), [], |r| r.get(0))
                .unwrap();
            println!("  {label:<16} {table:<26} not in the current schema ({n} rows left behind)");
            assert_eq!(n, 0, "{label}.{table}: rows in a table the store no longer has");
            continue;
        };
        let shared: Vec<String> = cols
            .iter()
            .filter(|c| new_cols.iter().any(|(n, _)| n.eq_ignore_ascii_case(c)))
            .cloned()
            .collect();
        let dropped: Vec<&String> = cols.iter().filter(|c| !shared.contains(c)).collect();
        let expected = duck_rows(&duck, &table, &shared);
        let got = skill_rows(conn, &table, &shared);
        println!(
            "  {label:<16} {table:<26} rows duckdb={:<7} skdb={:<7} cols={}{}",
            expected.len(),
            got.len(),
            shared.len(),
            if dropped.is_empty() {
                String::new()
            } else {
                format!(" (not carried: {dropped:?})")
            }
        );
        if expected != got {
            let missing: Vec<_> = expected.iter().filter(|r| !got.contains(r)).take(3).collect();
            let extra: Vec<_> = got.iter().filter(|r| !expected.contains(r)).take(3).collect();
            panic!("{label}.{table}: rows differ\n  only in duckdb: {missing:?}\n  only in skdb:   {extra:?}");
        }
        tables += 1;
        rows += got.len();
    }
    (tables, rows)
}

#[test]
#[ignore = "requires SKILL_DUCK_FIXTURE with src/ and run/ copies of ~/.skill's .duckdb stores"]
fn imports_every_real_duckdb_store_value_for_value() {
    let Ok(root) = std::env::var("SKILL_DUCK_FIXTURE") else {
        panic!("set SKILL_DUCK_FIXTURE (see the module docs)");
    };
    let (src, run) = (Path::new(&root).join("src"), Path::new(&root).join("run"));
    let t0 = std::time::Instant::now();
    let (mut tables, mut rows) = (0, 0);
    let mut add = |(t, r): (usize, usize)| {
        tables += t;
        rows += r;
    };

    macro_rules! store {
        ($file:literal, $open:expr) => {
            if run.join($file).exists() {
                let started = std::time::Instant::now();
                let conn = $open;
                assert!(
                    run.join(concat!($file, ".bak")).exists(),
                    "{} was not moved to .bak",
                    $file
                );
                println!("{} imported in {:.2?}", $file, started.elapsed());
                add(check(&src.join($file), &conn, $file));
            }
        };
    }

    store!(
        "labels.duckdb",
        skill_data::label_store::LabelStore::connect(&run).unwrap()
    );
    store!("activity.duckdb", {
        skill_data::activity_store::ActivityStore::open(&run).unwrap();
        skill_data::duck::open(&run.join(skill_constants::ACTIVITY_FILE)).unwrap()
    });
    store!("screenshots.duckdb", {
        skill_data::screenshot_store::ScreenshotStore::open(&run).unwrap();
        skill_data::duck::open(&run.join(skill_constants::SCREENSHOTS_SQLITE)).unwrap()
    });

    for (date, day) in skill_data::util::date_dirs(&run) {
        if !day.join("eeg.duckdb").exists() {
            continue;
        }
        let started = std::time::Instant::now();
        let conn = skill_data::eeg_store::open(&day).unwrap();
        println!("{date}/eeg.duckdb imported in {:.2?}", started.elapsed());
        add(check(
            &src.join(&date).join("eeg.duckdb"),
            &conn,
            &format!("{date}/eeg"),
        ));
    }

    println!("verified {tables} tables, {rows} rows in {:.2?}", t0.elapsed());
    assert!(tables > 0, "fixture contained no stores");
}

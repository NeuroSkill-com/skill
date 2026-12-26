// SPDX-License-Identifier: GPL-3.0-only
//! One-time import of a `<name>.duckdb` file (with its `.wal`) written by
//! releases that stored data in DuckDB. Every table the store also has is
//! copied, columns matched by name; DuckDB hands the rows over as Arrow, the
//! same Arrow this crate stores.

use std::path::Path;

use anyhow::Context;
use datafusion::arrow::array::{ArrayRef, RecordBatch};
use datafusion::arrow::compute::concat_batches;

use crate::{already_imported, back_up, in_transaction, record_import, table_columns, Connection, ImportReport};

pub fn import(conn: &Connection, path: &Path) -> anyhow::Result<Option<ImportReport>> {
    if !path.is_file() {
        return Ok(None);
    }
    let source_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if already_imported(conn, &source_name)? {
        return Ok(None);
    }
    let duck = duckdb::Connection::open_with_flags(
        path,
        duckdb::Config::default().enable_autoload_extension(false)?.threads(2)?,
    )
    .with_context(|| format!("open {}", path.display()))?;
    let names: Vec<String> = duck
        .prepare("SELECT table_name FROM information_schema.tables WHERE table_schema = 'main' AND table_type = 'BASE TABLE'")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut report = ImportReport {
        source: path.to_path_buf(),
        ..Default::default()
    };
    in_transaction(conn, || {
        let mut total = 0u64;
        for name in names.iter().filter(|n| !n.starts_with('_')) {
            let Ok(cols) = table_columns(conn, name) else {
                continue; // a table this release no longer has
            };
            let n = import_table(&duck, conn, name, &cols).with_context(|| format!("import table {name}"))?;
            report.tables.push((name.clone(), n));
            total += n;
        }
        record_import(conn, &source_name, total)?;
        Ok(())
    })?;
    drop(duck);
    report.backup = back_up(path, &[".wal"]);
    eprintln!(
        "[skill-db] imported {} from {}: {:?}",
        source_name,
        path.display(),
        report.tables
    );
    Ok(Some(report))
}

fn import_table(
    duck: &duckdb::Connection,
    conn: &Connection,
    table: &str,
    cols: &[(String, String)],
) -> anyhow::Result<u64> {
    let source: Vec<String> = duck
        .prepare("SELECT column_name FROM information_schema.columns WHERE table_schema = 'main' AND table_name = ?")?
        .query_map([table], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let shared: Vec<Option<usize>> = cols
        .iter()
        .map(|(name, _)| source.iter().position(|s| s.eq_ignore_ascii_case(name)))
        .collect();
    let picked: Vec<&String> = shared.iter().flatten().map(|&i| &source[i]).collect();
    if picked.is_empty() {
        anyhow::bail!("no columns in common");
    }
    let list = picked
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = duck.prepare(&format!("SELECT {list} FROM \"{}\"", table.replace('"', "\"\"")))?;
    let batches: Vec<RecordBatch> = stmt.query_arrow([])?.collect();
    let Some(first) = batches.first() else {
        return Ok(0);
    };
    let all = concat_batches(&first.schema(), &batches)?;
    let n = all.num_rows();
    if n == 0 {
        return Ok(0);
    }
    let before: i64 = conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0))?;
    let mut next = 0usize;
    let columns: Vec<Option<ArrayRef>> = shared
        .iter()
        .map(|s| {
            s.map(|_| {
                next += 1;
                all.column(next - 1).clone()
            })
        })
        .collect();
    conn.append_columns(table, columns, n)?;
    let after: i64 = conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0))?;
    if after - before != n as i64 {
        anyhow::bail!(
            "row count mismatch: read {n} from duckdb, table gained {}",
            after - before
        );
    }
    Ok(n as u64)
}

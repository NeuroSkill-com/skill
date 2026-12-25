// SPDX-License-Identifier: GPL-3.0-only
//! INSERT / UPDATE / DELETE: planned against a snapshot, producing [`Op`]s.
//! Nothing here mutates state — [`Database::write`] applies the ops.

use std::collections::HashSet;
use std::sync::Arc;

use datafusion::arrow::array::{new_null_array, Array, ArrayRef, AsArray, RecordBatch, UInt32Array, UInt64Array};
use datafusion::arrow::compute::{cast_with_options, concat_batches, take, CastOptions};
use datafusion::arrow::datatypes::{DataType, Field, Schema, UInt64Type};
use datafusion::common::ScalarValue;
use datafusion::datasource::MemTable;
use datafusion::sql::sqlparser::ast::{
    self, AssignmentTarget, ConflictTarget, Delete, Expr, FromTable, Insert, OnConflictAction, OnInsert, SelectItem,
    SetExpr, SqliteOnConflict, TableFactor, TableObject, TableWithJoins, Update, UpdateTableFromKind,
};

use super::catalog::TableDef;
use super::sql::{self, quote};
use super::storage::Op;
use super::{arrow, df, Database, Output, State, Table, ROWID};
use crate::Error;

const CAST: CastOptions<'static> = CastOptions {
    safe: false,
    format_options: datafusion::arrow::util::display::FormatOptions::new(),
};

/// Cast each column of `batch` to the table's type (columns are positional).
pub fn conform(def: &TableDef, batch: RecordBatch) -> Result<RecordBatch, Error> {
    let schema = def.schema();
    if batch.num_columns() != schema.fields().len() {
        return Err(Error::Sql(format!(
            "Binder Error: table {} has {} columns but {} values were supplied",
            def.name,
            schema.fields().len(),
            batch.num_columns()
        )));
    }
    let cols = (batch.columns().iter().zip(schema.fields()))
        .map(|(a, f)| cast_column(a, f.data_type(), &def.name, f.name()))
        .collect::<Result<Vec<_>, _>>()?;
    RecordBatch::try_new(schema, cols).map_err(arrow)
}

/// `a` cast to the type of column `c` of `def`.
pub fn cast_to(a: &ArrayRef, def: &TableDef, c: usize) -> Result<ArrayRef, Error> {
    cast_column(a, &def.columns[c].data_type(), &def.name, &def.columns[c].name)
}

fn cast_column(a: &ArrayRef, to: &DataType, table: &str, column: &str) -> Result<ArrayRef, Error> {
    if a.data_type() == to {
        return Ok(a.clone());
    }
    cast_with_options(a, to, &CAST).map_err(|e| Error::Sql(format!("Conversion Error: {table}.{column}: {e}")))
}

pub fn check_not_null(def: &TableDef, batch: &RecordBatch) -> Result<(), Error> {
    for (c, col) in def.columns.iter().enumerate() {
        if col.not_null && batch.column(c).null_count() > 0 {
            return Err(Error::Sql(format!(
                "Constraint Error: NOT NULL constraint failed: {}.{}",
                def.name, col.name
            )));
        }
    }
    Ok(())
}

/// A literal expression's value, without planning (`None` if not a literal).
fn literal_value(e: &Expr) -> Option<ScalarValue> {
    match e {
        Expr::Value(v) => Some(match &v.value {
            ast::Value::Null => ScalarValue::Null,
            ast::Value::Boolean(b) => ScalarValue::Boolean(Some(*b)),
            ast::Value::Number(s, _) => match s.parse::<i64>() {
                Ok(i) => ScalarValue::Int64(Some(i)),
                Err(_) => ScalarValue::Float64(Some(s.parse::<f64>().ok()?)),
            },
            ast::Value::SingleQuotedString(s) | ast::Value::EscapedStringLiteral(s) => {
                ScalarValue::Utf8(Some(s.clone()))
            }
            ast::Value::HexStringLiteral(h) => ScalarValue::Binary(Some(hex(h)?)),
            _ => return None,
        }),
        Expr::UnaryOp {
            op: ast::UnaryOperator::Minus,
            expr,
        } => match literal_value(expr)? {
            ScalarValue::Int64(Some(i)) => Some(ScalarValue::Int64(Some(-i))),
            ScalarValue::Float64(Some(f)) => Some(ScalarValue::Float64(Some(-f))),
            _ => None,
        },
        Expr::Nested(inner) => literal_value(inner),
        _ => None,
    }
}

fn hex(h: &str) -> Option<Vec<u8>> {
    if h.len() % 2 != 0 {
        return None;
    }
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok())
        .collect()
}

fn scalars_to_array(values: Vec<ScalarValue>, to: &DataType) -> Result<ArrayRef, Error> {
    let mut typed = Vec::with_capacity(values.len());
    for v in values {
        typed.push(if v.is_null() {
            ScalarValue::try_from(to).map_err(df)?
        } else {
            v.cast_to(to)
                .map_err(|e| Error::Sql(format!("Conversion Error: {}", e.strip_backtrace())))?
        });
    }
    if typed.is_empty() {
        return Ok(new_null_array(to, 0));
    }
    ScalarValue::iter_to_array(typed).map_err(df)
}

/// Where a qualified reference to the target table points: its alias, or
/// its name.
fn table_ref(twj: &TableWithJoins) -> Result<(String, String), Error> {
    match &twj.relation {
        TableFactor::Table { name, alias, .. } => {
            let table = sql::object_name(name);
            let r = alias.as_ref().map_or_else(|| table.clone(), |a| sql::ident(&a.name));
            Ok((table, r))
        }
        other => Err(Error::Sql(format!("unsupported DML target {other}"))),
    }
}

/// Ops for an INSERT, the rows it appended, and the rows it updated.
type Resolved = (Vec<Op>, Option<RecordBatch>, Option<RecordBatch>);

/// What to do when an inserted row hits an existing key.
enum Conflict {
    Error,
    Ignore,
    Replace,
    Update(Box<ConflictUpdate>),
}

struct ConflictUpdate {
    target: Option<Vec<String>>,
    assignments: Vec<ast::Assignment>,
    selection: Option<Expr>,
}

impl Database {
    /// The source rows of an INSERT, cast to the columns `cols` of `def`.
    fn insert_source(
        &self,
        base: &State,
        def: &TableDef,
        cols: &[usize],
        source: Option<&ast::Query>,
    ) -> Result<Vec<ArrayRef>, Error> {
        let Some(query) = source else {
            // DEFAULT VALUES: one row, every column defaulted.
            return Ok(Vec::new());
        };
        // Fast path: VALUES of literals (every bound parameter is one) — no
        // planning, straight to arrays of the column types.
        if let SetExpr::Values(values) = query.body.as_ref() {
            if query.with.is_none() && query.order_by.is_none() && query.limit_clause.is_none() {
                let rows = &values.rows;
                if rows.iter().all(|r| r.len() == cols.len()) {
                    let lits: Option<Vec<Vec<ScalarValue>>> = rows
                        .iter()
                        .map(|r| r.iter().map(literal_value).collect::<Option<Vec<_>>>())
                        .collect();
                    if let Some(lits) = lits {
                        return cols
                            .iter()
                            .enumerate()
                            .map(|(i, &c)| {
                                let column = &def.columns[c];
                                scalars_to_array(lits.iter().map(|r| r[i].clone()).collect(), &column.data_type())
                                    .map_err(|e| match e {
                                        Error::Sql(m) => Error::Sql(format!("{m} ({}.{})", def.name, column.name)),
                                        e => e,
                                    })
                            })
                            .collect();
                    }
                } else {
                    return Err(Error::Sql(format!(
                        "Binder Error: table {} has {} columns but {} values were supplied",
                        def.name,
                        cols.len(),
                        rows.first().map_or(0, |r| r.len())
                    )));
                }
            }
        }
        let text = query.to_string();
        let ctx = self.context(base, &text, None)?;
        let out = self.query(&ctx, ast::Statement::Query(Box::new(query.clone())))?;
        if out.schema.fields().len() != cols.len() {
            return Err(Error::Sql(format!(
                "Binder Error: table {} has {} columns but {} values were supplied",
                def.name,
                cols.len(),
                out.schema.fields().len()
            )));
        }
        let batch = concat_batches(&out.schema, &out.batches).map_err(arrow)?;
        cols.iter()
            .enumerate()
            .map(|(i, &c)| {
                cast_column(
                    batch.column(i),
                    &def.columns[c].data_type(),
                    &def.name,
                    &def.columns[c].name,
                )
            })
            .collect()
    }

    /// `n` values of column `c`'s default.
    pub(super) fn default_values(&self, base: &State, def: &TableDef, c: usize, n: usize) -> Result<ArrayRef, Error> {
        let col = &def.columns[c];
        let dt = col.data_type();
        let Some(text) = &col.default else {
            return Ok(new_null_array(&dt, n));
        };
        let expr = sql::parse_expr(text)?;
        if let Some(v) = literal_value(&expr) {
            let v = if v.is_null() {
                ScalarValue::try_from(&dt).map_err(df)?
            } else {
                v.cast_to(&dt).map_err(df)?
            };
            return v.to_array_of_size(n).map_err(df);
        }
        if let Expr::Function(f) = &expr {
            if sql::object_name(&f.name) == "nextval" {
                if let ast::FunctionArguments::List(list) = &f.args {
                    if let Some(ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(arg))) = list.args.first() {
                        if let Some(ScalarValue::Utf8(Some(seq))) = literal_value(arg) {
                            let seq = seq.to_ascii_lowercase();
                            let ids = (0..n)
                                .map(|_| self.seqs().next(&seq).map_err(df))
                                .collect::<Result<Vec<i64>, _>>()?;
                            let a: ArrayRef = Arc::new(datafusion::arrow::array::Int64Array::from(ids));
                            return cast_column(&a, &dt, &def.name, &col.name);
                        }
                    }
                }
            }
        }
        // Anything else (now(), expressions): evaluated once per statement.
        let mut stmt = sql::parse(&format!("SELECT {text}"))?.remove(0);
        sql::rewrite(&mut stmt);
        let ctx = self.context(base, "", None)?;
        let out = self.query(&ctx, stmt)?;
        let batch = concat_batches(&out.schema, &out.batches).map_err(arrow)?;
        if batch.num_rows() != 1 {
            return Err(Error::Sql(format!(
                "default of {}.{} is not a scalar",
                def.name, col.name
            )));
        }
        let v = ScalarValue::try_from_array(batch.column(0), 0).map_err(df)?;
        let v = if v.is_null() {
            ScalarValue::try_from(&dt).map_err(df)?
        } else {
            v.cast_to(&dt).map_err(df)?
        };
        v.to_array_of_size(n).map_err(df)
    }

    /// Project `items` over `rows` of `def` — RETURNING.
    fn returning(&self, def: &TableDef, rows: RecordBatch, items: &[SelectItem]) -> Result<Output, Error> {
        let ctx = self.context(&State::default(), "", None)?;
        let provider = MemTable::try_new(def.schema(), vec![vec![rows]]).map_err(df)?;
        ctx.register_table(def.name.as_str(), Arc::new(provider)).map_err(df)?;
        let list = items.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
        let mut stmt = sql::parse(&format!("SELECT {list} FROM {}", quote(&def.name)))?.remove(0);
        sql::rewrite(&mut stmt);
        self.query(&ctx, stmt)
    }

    pub(super) fn plan_insert(&self, base: &State, ins: Insert) -> Result<(Vec<Op>, Output), Error> {
        let name = match &ins.table {
            TableObject::TableName(n) => sql::object_name(n),
            other => return Err(Error::Sql(format!("unsupported INSERT target {other}"))),
        };
        let table = base.table(&name)?;
        let def = &table.def;
        let cols: Vec<usize> = if ins.columns.is_empty() {
            (0..def.columns.len()).collect()
        } else {
            ins.columns
                .iter()
                .map(|c| {
                    let n = sql::object_name(c);
                    def.column_index(&n).ok_or_else(|| {
                        Error::Sql(format!(
                            "Binder Error: Table \"{}\" does not have a column with name \"{n}\"",
                            def.name
                        ))
                    })
                })
                .collect::<Result<_, _>>()?
        };
        let source = self.insert_source(base, def, &cols, ins.source.as_deref())?;
        let n = source.first().map_or(1, |a| a.len());
        let mut arrays = Vec::with_capacity(def.columns.len());
        for c in 0..def.columns.len() {
            arrays.push(match cols.iter().position(|&x| x == c) {
                Some(i) if !source.is_empty() => source[i].clone(),
                _ => self.default_values(base, def, c, n)?,
            });
        }
        let batch = RecordBatch::try_new(def.schema(), arrays).map_err(arrow)?;
        check_not_null(def, &batch)?;

        let conflict = match (&ins.or, &ins.on) {
            (Some(SqliteOnConflict::Replace), _) => Conflict::Replace,
            (Some(SqliteOnConflict::Ignore), _) => Conflict::Ignore,
            (_, Some(OnInsert::OnConflict(oc))) => match &oc.action {
                OnConflictAction::DoNothing => Conflict::Ignore,
                OnConflictAction::DoUpdate(u) => Conflict::Update(Box::new(ConflictUpdate {
                    target: match &oc.conflict_target {
                        Some(ConflictTarget::Columns(cs)) => Some(cs.iter().map(sql::ident).collect()),
                        _ => None,
                    },
                    assignments: u.assignments.clone(),
                    selection: u.selection.clone(),
                })),
            },
            _ if ins.replace_into => Conflict::Replace,
            _ => Conflict::Error,
        };
        let (ops, inserted, updated) = self.resolve_conflicts(table, batch, conflict)?;
        let changes =
            inserted.as_ref().map_or(0, RecordBatch::num_rows) + updated.as_ref().map_or(0, RecordBatch::num_rows);
        let out = match &ins.returning {
            Some(items) => {
                let mut parts: Vec<RecordBatch> = Vec::new();
                parts.extend(updated);
                parts.extend(inserted);
                let rows = concat_batches(&def.schema(), &parts).map_err(arrow)?;
                let mut out = self.returning(def, rows, items)?;
                out.changes = changes;
                out
            }
            None => Output::changed(changes),
        };
        Ok((ops, out))
    }

    /// Check `batch` against the table's unique keys and turn it into ops per
    /// the conflict clause. Returns the ops, the rows appended, and the rows
    /// as updated (ON CONFLICT DO UPDATE).
    fn resolve_conflicts(&self, table: &Table, batch: RecordBatch, conflict: Conflict) -> Result<Resolved, Error> {
        let def = &table.def;
        let n = batch.num_rows();
        let append = |b: RecordBatch| Op::Append {
            table: def.name.clone(),
            batch: b,
        };
        if def.uniques.is_empty() || n == 0 {
            return Ok((vec![append(batch.clone())], Some(batch), None));
        }
        let keys: Vec<Vec<Option<Box<[u8]>>>> = (0..def.uniques.len())
            .map(|u| table.row_keys(u, &batch))
            .collect::<Result<_, _>>()?;
        // For each new row: the unique key (if any) it collides on, with an
        // existing row (`Some(true)`) or an earlier new row (`Some(false)`).
        let mut seen: Vec<HashSet<&[u8]>> = vec![HashSet::new(); def.uniques.len()];
        let mut hits: Vec<Option<(usize, bool)>> = vec![None; n];
        for i in 0..n {
            for u in 0..def.uniques.len() {
                let Some(k) = &keys[u][i] else { continue };
                if table.keys[u].contains(k) {
                    hits[i] = Some((u, true));
                    break;
                }
                if !seen[u].insert(k) {
                    hits[i] = Some((u, false));
                    break;
                }
            }
        }
        if hits.iter().all(Option::is_none) {
            return Ok((vec![append(batch.clone())], Some(batch), None));
        }
        let take_rows = |rows: &[usize]| -> Result<RecordBatch, Error> {
            let idx = UInt32Array::from(rows.iter().map(|&r| r as u32).collect::<Vec<_>>());
            let cols = batch
                .columns()
                .iter()
                .map(|c| take(c, &idx, None).map_err(arrow))
                .collect::<Result<Vec<_>, _>>()?;
            RecordBatch::try_new(batch.schema(), cols).map_err(arrow)
        };
        match conflict {
            Conflict::Error => {
                let (u, _) = hits.iter().flatten().next().copied().unwrap_or((0, true));
                Err(table.duplicate(u))
            }
            Conflict::Ignore => {
                let keep: Vec<usize> = (0..n).filter(|&i| hits[i].is_none()).collect();
                let rows = take_rows(&keep)?;
                let ops = if rows.num_rows() > 0 {
                    vec![append(rows.clone())]
                } else {
                    vec![]
                };
                Ok((ops, Some(rows), None))
            }
            Conflict::Replace => {
                // Later new rows win over earlier ones with the same key;
                // existing rows with any matching key are deleted.
                let mut keep = vec![true; n];
                for unique_keys in &keys {
                    let mut last: std::collections::HashMap<&[u8], usize> = std::collections::HashMap::new();
                    for (i, k) in unique_keys.iter().enumerate() {
                        if let Some(k) = k {
                            if let Some(prev) = last.insert(k, i) {
                                keep[prev] = false;
                            }
                        }
                    }
                }
                let mut delete: Vec<u32> = Vec::new();
                for u in 0..def.uniques.len() {
                    if !(0..n).any(|i| keep[i] && keys[u][i].as_ref().is_some_and(|k| table.keys[u].contains(k))) {
                        continue;
                    }
                    let pos = table.key_positions(u)?;
                    for i in (0..n).filter(|&i| keep[i]) {
                        if let Some(&p) = keys[u][i].as_ref().and_then(|k| pos.get(k)) {
                            delete.push(p as u32);
                        }
                    }
                }
                delete.sort_unstable();
                delete.dedup();
                let rows = take_rows(&(0..n).filter(|&i| keep[i]).collect::<Vec<_>>())?;
                let mut ops = Vec::new();
                if !delete.is_empty() {
                    ops.push(Op::Delete {
                        table: def.name.clone(),
                        rows: delete,
                    });
                }
                ops.push(append(rows.clone()));
                Ok((ops, Some(rows), None))
            }
            Conflict::Update(u) => {
                let ConflictUpdate {
                    target,
                    assignments,
                    selection,
                } = *u;
                self.conflict_update(table, &batch, &keys, &hits, target, &assignments, selection, &take_rows)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn conflict_update(
        &self,
        table: &Table,
        batch: &RecordBatch,
        keys: &[Vec<Option<Box<[u8]>>>],
        hits: &[Option<(usize, bool)>],
        target: Option<Vec<String>>,
        assignments: &[ast::Assignment],
        selection: Option<Expr>,
        take_rows: &dyn Fn(&[usize]) -> Result<RecordBatch, Error>,
    ) -> Result<Resolved, Error> {
        let def = &table.def;
        let n = batch.num_rows();
        let target_u = match &target {
            Some(cols) => def
                .uniques
                .iter()
                .position(|u| {
                    u.columns.len() == cols.len() && u.columns.iter().all(|c| cols.iter().any(|t| t.eq_ignore_ascii_case(c)))
                })
                .ok_or_else(|| {
                    Error::Sql(format!(
                        "Binder Error: The specified columns as conflict target are not referenced by a UNIQUE/PRIMARY KEY CONSTRAINT on {}",
                        def.name
                    ))
                })?,
            None => hits.iter().flatten().next().map_or(0, |h| h.0),
        };
        let pos = table.key_positions(target_u)?;
        // New row → existing row it updates. A key repeated within the batch
        // updates the row once per occurrence; the last one wins.
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let mut fresh: Vec<usize> = Vec::new();
        for i in 0..n {
            match keys[target_u][i].as_ref().and_then(|k| pos.get(k)) {
                Some(&p) => pairs.push((i, p)),
                None if hits[i].is_some() => {
                    return Err(table.duplicate(hits[i].map_or(target_u, |h| h.0)));
                }
                None => fresh.push(i),
            }
        }
        let mut ops = Vec::new();
        let mut updated_out = None;
        if !pairs.is_empty() {
            let data = table.data()?;
            let k_field = Field::new("__k", DataType::UInt64, false);
            let ks: ArrayRef = Arc::new(UInt64Array::from_iter_values(0..pairs.len() as u64));
            let with_k = |b: RecordBatch| -> Result<RecordBatch, Error> {
                let mut fields: Vec<Field> = b.schema().fields().iter().map(|f| f.as_ref().clone()).collect();
                fields.push(k_field.clone());
                let mut cols = b.columns().to_vec();
                cols.push(ks.clone());
                RecordBatch::try_new(Arc::new(Schema::new(fields)), cols).map_err(arrow)
            };
            let existing_idx = UInt32Array::from(pairs.iter().map(|&(_, p)| p as u32).collect::<Vec<_>>());
            let existing = RecordBatch::try_new(
                data.schema(),
                data.columns()
                    .iter()
                    .map(|c| take(c, &existing_idx, None).map_err(arrow))
                    .collect::<Result<Vec<_>, _>>()?,
            )
            .map_err(arrow)?;
            let excluded = take_rows(&pairs.iter().map(|&(i, _)| i).collect::<Vec<_>>())?;

            let ctx = self.context(&State::default(), "", None)?;
            let t = with_k(existing.clone())?;
            ctx.register_table(
                def.name.as_str(),
                Arc::new(MemTable::try_new(t.schema(), vec![vec![t]]).map_err(df)?),
            )
            .map_err(df)?;
            let e = with_k(excluded)?;
            ctx.register_table(
                "excluded",
                Arc::new(MemTable::try_new(e.schema(), vec![vec![e]]).map_err(df)?),
            )
            .map_err(df)?;
            let names: Vec<String> = def.columns.iter().map(|c| c.name.clone()).collect();
            let mut assigned: Vec<(usize, String)> = Vec::new();
            for a in assignments {
                let AssignmentTarget::ColumnName(col) = &a.target else {
                    return Err(Error::Sql("unsupported ON CONFLICT assignment".into()));
                };
                let c = sql::object_name(col);
                let ci = def
                    .column_index(&c)
                    .ok_or_else(|| Error::Sql(format!("Binder Error: no column {c} in {}", def.name)))?;
                let mut v = a.value.clone();
                sql::qualify(&mut v, &def.name, &names);
                assigned.push((ci, v.to_string()));
            }
            let t = quote(&def.name);
            let mut text = format!("SELECT {t}.__k");
            for (j, (_, v)) in assigned.iter().enumerate() {
                text.push_str(&format!(", ({v}) AS __v{j}"));
            }
            text.push_str(&format!(" FROM {t} JOIN excluded ON {t}.__k = excluded.__k"));
            if let Some(mut sel) = selection {
                sql::qualify(&mut sel, &def.name, &names);
                text.push_str(&format!(" WHERE {sel}"));
            }
            let mut stmt = sql::parse(&text)?.remove(0);
            sql::rewrite(&mut stmt);
            let out = self.query(&ctx, stmt)?;
            let res = concat_batches(&out.schema, &out.batches).map_err(arrow)?;
            let kcol = cast_with_options(res.column(0), &DataType::UInt64, &CAST).map_err(arrow)?;
            let kcol = kcol.as_primitive::<UInt64Type>();
            // Last occurrence per existing row wins; rows ascending.
            let mut by_row: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
            for r in 0..res.num_rows() {
                let k = kcol.value(r) as usize;
                by_row.insert(pairs[k].1, r);
            }
            if !by_row.is_empty() {
                let res_idx = UInt32Array::from(by_row.values().map(|&r| r as u32).collect::<Vec<_>>());
                let row_idx = UInt32Array::from(by_row.keys().map(|&p| p as u32).collect::<Vec<_>>());
                let mut cols = data
                    .columns()
                    .iter()
                    .map(|c| take(c, &row_idx, None).map_err(arrow))
                    .collect::<Result<Vec<_>, _>>()?;
                for (j, (ci, _)) in assigned.iter().enumerate() {
                    let v = take(res.column(j + 1), &res_idx, None).map_err(arrow)?;
                    cols[*ci] = cast_column(&v, &def.columns[*ci].data_type(), &def.name, &def.columns[*ci].name)?;
                }
                let updated = RecordBatch::try_new(def.schema(), cols).map_err(arrow)?;
                check_not_null(def, &updated)?;
                ops.push(Op::Update {
                    table: def.name.clone(),
                    rows: by_row.keys().map(|&p| p as u32).collect(),
                    batch: updated.clone(),
                });
                updated_out = Some(updated);
            }
        }
        let rows = take_rows(&fresh)?;
        if rows.num_rows() > 0 {
            ops.push(Op::Append {
                table: def.name.clone(),
                batch: rows.clone(),
            });
        }
        Ok((ops, Some(rows), updated_out))
    }

    /// Row positions (ascending, distinct) a `SELECT <ref>.__rowid …` returns,
    /// with the result's other columns reordered to match.
    fn rowid_query(&self, base: &State, table: &str, text: &str) -> Result<(Vec<u32>, RecordBatch), Error> {
        let mut stmt = sql::parse(text)?.remove(0);
        sql::rewrite(&mut stmt);
        let ctx = self.context(base, text, Some(table))?;
        let out = self.query(&ctx, stmt)?;
        let res = concat_batches(&out.schema, &out.batches).map_err(arrow)?;
        let ids = cast_with_options(res.column(0), &DataType::UInt64, &CAST).map_err(arrow)?;
        let ids = ids.as_primitive::<UInt64Type>();
        let mut order: Vec<(u64, usize)> = (0..res.num_rows()).map(|r| (ids.value(r), r)).collect();
        order.sort_unstable();
        order.dedup_by_key(|(id, _)| *id);
        let idx = UInt32Array::from(order.iter().map(|&(_, r)| r as u32).collect::<Vec<_>>());
        let cols = res
            .columns()
            .iter()
            .map(|c| take(c, &idx, None).map_err(arrow))
            .collect::<Result<Vec<_>, _>>()?;
        let res = RecordBatch::try_new(res.schema(), cols).map_err(arrow)?;
        Ok((order.into_iter().map(|(id, _)| id as u32).collect(), res))
    }

    pub(super) fn plan_update(&self, base: &State, upd: Update) -> Result<(Vec<Op>, Output), Error> {
        let (name, tref) = table_ref(&upd.table)?;
        let table = base.table(&name)?;
        let def = &table.def;
        let mut assigned: Vec<(usize, String)> = Vec::new();
        for a in &upd.assignments {
            let AssignmentTarget::ColumnName(col) = &a.target else {
                return Err(Error::Sql("unsupported UPDATE assignment".into()));
            };
            let c = sql::object_name(col);
            let ci = def.column_index(&c).ok_or_else(|| {
                Error::Sql(format!(
                    "Binder Error: Table \"{}\" does not have a column with name \"{c}\"",
                    def.name
                ))
            })?;
            assigned.push((ci, a.value.to_string()));
        }
        let mut text = format!("SELECT {}.{ROWID}", quote(&tref));
        // Aliased: DataFusion rejects two identical expressions (`0, 0`).
        for (j, (_, v)) in assigned.iter().enumerate() {
            text.push_str(&format!(", ({v}) AS __v{j}"));
        }
        text.push_str(&format!(" FROM {}", upd.table));
        let from = match &upd.from {
            Some(UpdateTableFromKind::BeforeSet(f) | UpdateTableFromKind::AfterSet(f)) => f.clone(),
            None => Vec::new(),
        };
        for f in &from {
            text.push_str(&format!(", {f}"));
        }
        if let Some(sel) = &upd.selection {
            text.push_str(&format!(" WHERE {sel}"));
        }
        let (rows, res) = self.rowid_query(base, &def.name, &text)?;
        if rows.is_empty() {
            let out = match &upd.returning {
                Some(items) => self.returning(def, RecordBatch::new_empty(def.schema()), items)?,
                None => Output::changed(0),
            };
            return Ok((Vec::new(), out));
        }
        let data = table.data()?;
        let idx = UInt32Array::from(rows.clone());
        let mut cols = data
            .columns()
            .iter()
            .map(|c| take(c, &idx, None).map_err(arrow))
            .collect::<Result<Vec<_>, _>>()?;
        for (j, (ci, _)) in assigned.iter().enumerate() {
            cols[*ci] = cast_column(
                res.column(j + 1),
                &def.columns[*ci].data_type(),
                &def.name,
                &def.columns[*ci].name,
            )?;
        }
        let updated = RecordBatch::try_new(def.schema(), cols).map_err(arrow)?;
        check_not_null(def, &updated)?;
        // A changed key column must stay unique.
        let touches_key = assigned.iter().any(|(ci, _)| {
            def.uniques
                .iter()
                .any(|u| u.columns.iter().any(|c| c.eq_ignore_ascii_case(&def.columns[*ci].name)))
        });
        if touches_key {
            let mut probe = table.as_ref().clone();
            probe.batches = vec![super::overwrite_rows(&data, &rows, &updated)?];
            probe.rebuild_keys()?;
        }
        let changes = rows.len();
        let out = match &upd.returning {
            Some(items) => {
                let mut out = self.returning(def, updated.clone(), items)?;
                out.changes = changes;
                out
            }
            None => Output::changed(changes),
        };
        Ok((
            vec![Op::Update {
                table: def.name.clone(),
                rows,
                batch: updated,
            }],
            out,
        ))
    }

    pub(super) fn plan_delete(&self, base: &State, del: Delete) -> Result<(Vec<Op>, Output), Error> {
        let from = match &del.from {
            FromTable::WithFromKeyword(f) | FromTable::WithoutKeyword(f) => f,
        };
        let first = from
            .first()
            .ok_or_else(|| Error::Sql("DELETE without a table".into()))?;
        let (name, tref) = table_ref(first)?;
        let table = base.table(&name)?;
        let def = &table.def;
        let mut text = format!("SELECT {}.{ROWID} FROM {first}", quote(&tref));
        for f in from.iter().skip(1).chain(del.using.iter().flatten()) {
            text.push_str(&format!(", {f}"));
        }
        if let Some(sel) = &del.selection {
            text.push_str(&format!(" WHERE {sel}"));
        }
        let (rows, _) = self.rowid_query(base, &def.name, &text)?;
        let changes = rows.len();
        let out = match &del.returning {
            Some(items) => {
                let data = table.data()?;
                let idx = UInt32Array::from(rows.clone());
                let gone = RecordBatch::try_new(
                    def.schema(),
                    data.columns()
                        .iter()
                        .map(|c| take(c, &idx, None).map_err(arrow))
                        .collect::<Result<Vec<_>, _>>()?,
                )
                .map_err(arrow)?;
                let mut out = self.returning(def, gone, items)?;
                out.changes = changes;
                out
            }
            None => Output::changed(changes),
        };
        let ops = if rows.is_empty() {
            Vec::new()
        } else {
            vec![Op::Delete {
                table: def.name.clone(),
                rows,
            }]
        };
        Ok((ops, out))
    }
}

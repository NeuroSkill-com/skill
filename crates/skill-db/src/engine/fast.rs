// SPDX-License-Identifier: GPL-3.0-only
//! Point queries without DataFusion: `SELECT <columns> FROM <table> WHERE
//! <unique column> = <literal>` — the stores' most frequent query — answered
//! from the table's key index. Planning alone costs DataFusion ~100 µs or
//! more; this is a hash lookup and a row copy.
//!
//! Only that exact shape qualifies. The statement is rebuilt in canonical
//! form from the parts this path understands and compared with the parsed
//! statement's own text: any other clause (ORDER BY, LIMIT, GROUP BY, joins,
//! WITH, DISTINCT, functions in the select list…) makes them differ, and the
//! query goes to DataFusion as before.

use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, RecordBatch};
use datafusion::arrow::datatypes::{Field, Schema};
use datafusion::arrow::row::{RowConverter, SortField};
use datafusion::sql::sqlparser::ast::{BinaryOperator, Expr, SelectItem, SetExpr, Statement, TableFactor};

use super::catalog::TableDef;
use super::{arrow, dml, sql, Output, State, Table};
use crate::Error;

/// The answer to `stmt` if it is a point query on a unique key, else `None`.
pub fn point_query(state: &State, stmt: &Statement) -> Option<Result<Output, Error>> {
    let Statement::Query(q) = stmt else { return None };
    let SetExpr::Select(sel) = q.body.as_ref() else {
        return None;
    };
    let [from] = sel.from.as_slice() else { return None };
    if !from.joins.is_empty() {
        return None;
    }
    let TableFactor::Table { name, alias, .. } = &from.relation else {
        return None;
    };
    let table = state.table(&sql::object_name(name)).ok()?;
    let def = &table.def;
    let qualifier = alias
        .as_ref()
        .map_or_else(|| sql::object_name(name), |a| sql::ident(&a.name));

    let column = |e: &Expr| column(def, &qualifier, e);
    let positions = key_match(table, &qualifier, sel.selection.as_ref()?)?;

    // The select list: `*`, or plain columns (optionally aliased).
    let mut picks: Vec<(usize, String)> = Vec::new();
    for item in &sel.projection {
        match item {
            SelectItem::Wildcard(opts) if opts.to_string().is_empty() => {
                picks.extend(def.columns.iter().enumerate().map(|(i, c)| (i, c.name.clone())));
            }
            SelectItem::UnnamedExpr(e) => {
                let c = column(e)?;
                picks.push((c, def.columns[c].name.clone()));
            }
            SelectItem::ExprWithAlias { expr, alias } => picks.push((column(expr)?, sql::ident(alias))),
            _ => return None,
        }
    }

    // Nothing else in the statement: its text is exactly the canonical form.
    let projection = sel
        .projection
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let canonical = format!("SELECT {projection} FROM {from} WHERE {}", sel.selection.as_ref()?);
    if q.to_string() != canonical {
        return None;
    }

    Some((|| {
        let row = table.rows(&positions)?;
        let schema = Arc::new(Schema::new(
            picks
                .iter()
                .map(|(c, name)| Field::new(name, def.columns[*c].data_type(), true))
                .collect::<Vec<_>>(),
        ));
        let columns = picks.iter().map(|(c, _)| row.column(*c).clone()).collect();
        let batch = RecordBatch::try_new(schema.clone(), columns).map_err(arrow)?;
        Ok(Output {
            schema,
            batches: vec![batch],
            changes: 0,
        })
    })())
}

/// A column of `def` that `e` names: bare, or qualified by `qualifier` (the
/// table's name or alias).
fn column(def: &TableDef, qualifier: &str, e: &Expr) -> Option<usize> {
    let col = match e {
        Expr::Identifier(i) => sql::ident(i),
        Expr::CompoundIdentifier(parts)
            if parts.len() == 2 && sql::ident(&parts[0]).eq_ignore_ascii_case(qualifier) =>
        {
            sql::ident(&parts[1])
        }
        _ => return None,
    };
    def.column_index(&col)
}

/// Positions of the rows `selection` picks when it is `<single-column
/// unique key> = <literal>` (either way round), from the key index; `None`
/// for any other condition, or a literal that does not fit the column's type.
pub fn key_match(table: &Table, qualifier: &str, selection: &Expr) -> Option<Vec<u32>> {
    let def = &table.def;
    let Expr::BinaryOp {
        left,
        op: BinaryOperator::Eq,
        right,
    } = selection
    else {
        return None;
    };
    let (key_col, lit) = match (column(def, qualifier, left), column(def, qualifier, right)) {
        (Some(c), None) => (c, dml::literal_value(right)?),
        (None, Some(c)) => (c, dml::literal_value(left)?),
        _ => return None,
    };
    let u = def
        .uniques
        .iter()
        .position(|u| u.columns.len() == 1 && u.columns[0].eq_ignore_ascii_case(&def.columns[key_col].name))?;
    if lit.is_null() {
        return Some(Vec::new()); // `= NULL` matches nothing
    }
    // The literal as the column's type, as DataFusion would coerce it.
    let ty = def.columns[key_col].data_type();
    let value = lit.cast_to(&ty).ok()?;
    let array: ArrayRef = value.to_array_of_size(1).ok()?;
    let conv = RowConverter::new(vec![SortField::new(ty)]).ok()?;
    let rows = conv.convert_columns(&[array]).ok()?;
    Some(table.lookup(u, rows.row(0).as_ref()).into_iter().collect())
}

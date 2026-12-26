// SPDX-License-Identifier: GPL-3.0-only
//! Parsing, and the rewrites that make DuckDB-dialect SQL run on DataFusion.
//!
//! The stores' SQL was written for DuckDB. What differs, and is fixed here on
//! the AST before DataFusion plans it:
//!
//! - parameters: `?` and `?N` are replaced by literals (DataFusion's `$N`
//!   placeholders need types it often cannot infer, e.g. `SELECT ?`);
//! - `/` on integers is float division in DuckDB, integer division in
//!   DataFusion: the left operand is cast to DOUBLE. `//` is DuckDB's
//!   integer division;
//! - `make_timestamp(µs)` → `to_timestamp_micros`, `dayofweek(x)` →
//!   `date_part('dow', x)` (both Sunday = 0);
//! - a scalar subquery `(SELECT x … ORDER BY k LIMIT 1)` becomes
//!   `(SELECT first_value(x ORDER BY k) …)`: the same value (NULL when no
//!   row matches), and the aggregate form is one DataFusion can decorrelate
//!   — it cannot run a correlated subquery with LIMIT.

use std::ops::ControlFlow;

use datafusion::common::ScalarValue;
use datafusion::sql::sqlparser::ast::{
    self, BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, Ident, ObjectName, ObjectNamePart,
    Statement,
};
use datafusion::sql::sqlparser::dialect::DuckDbDialect;
use datafusion::sql::sqlparser::parser::Parser;

use crate::Error;

pub fn parse(sql: &str) -> Result<Vec<Statement>, Error> {
    Parser::parse_sql(&DuckDbDialect {}, sql).map_err(|e| Error::Sql(format!("Parser Error: {e}")))
}

pub fn parse_expr(sql: &str) -> Result<Expr, Error> {
    Parser::new(&DuckDbDialect {})
        .try_with_sql(sql)
        .and_then(|mut p| p.parse_expr())
        .map_err(|e| Error::Sql(format!("Parser Error: {e}")))
}

/// Statements sqlparser does not know, handled before parsing. `None` if
/// `sql` is not one of them.
pub fn special(sql: &str) -> Option<Special> {
    let t = sql.trim().trim_end_matches(';').trim().to_ascii_uppercase();
    match t.as_str() {
        "CHECKPOINT" | "FORCE CHECKPOINT" => Some(Special::Checkpoint),
        "VACUUM" | "VACUUM ANALYZE" | "ANALYZE" => Some(Special::NoOp),
        _ => None,
    }
}

pub enum Special {
    Checkpoint,
    NoOp,
}

/// The identifier as DuckDB resolves it: unquoted names are case-insensitive
/// (stored lower-case, as DataFusion normalizes them), quoted ones exact.
pub fn ident(i: &Ident) -> String {
    if i.quote_style.is_some() {
        i.value.clone()
    } else {
        i.value.to_ascii_lowercase()
    }
}

/// Last part of a (possibly schema-qualified) name: `main.t` → `t`.
pub fn object_name(name: &ObjectName) -> String {
    match name.0.last() {
        Some(ObjectNamePart::Identifier(i)) => ident(i),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Quote an identifier for generated SQL.
pub fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Replace `?` / `?N` / `$N` placeholders with literal values (in order of
/// appearance for bare `?`).
pub fn bind(stmt: &mut Statement, params: &[ScalarValue]) -> Result<(), Error> {
    let mut next = 0usize;
    let mut err = None;
    let _ = ast::visit_expressions_mut(stmt, |e| {
        if let Expr::Value(v) = e {
            if let ast::Value::Placeholder(p) = &v.value {
                let idx = if p == "?" {
                    next += 1;
                    next - 1
                } else {
                    match p[1..].parse::<usize>() {
                        Ok(n) if n >= 1 => n - 1,
                        _ => {
                            err = Some(Error::Sql(format!("unsupported placeholder {p}")));
                            return ControlFlow::Break(());
                        }
                    }
                };
                let Some(value) = params.get(idx) else {
                    err = Some(Error::InvalidParameterCount(idx + 1, params.len()));
                    return ControlFlow::Break(());
                };
                *e = literal(value);
            }
        }
        ControlFlow::Continue(())
    });
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Count of distinct parameters a statement takes.
pub fn placeholder_count(stmt: &mut Statement) -> usize {
    let (mut bare, mut max) = (0usize, 0usize);
    let _ = ast::visit_expressions_mut(stmt, |e| {
        if let Expr::Value(v) = e {
            if let ast::Value::Placeholder(p) = &v.value {
                if p == "?" {
                    bare += 1;
                } else if let Ok(n) = p[1..].parse::<usize>() {
                    max = max.max(n);
                }
            }
        }
        ControlFlow::<()>::Continue(())
    });
    bare.max(max)
}

/// A scalar as a SQL literal.
pub fn literal(v: &ScalarValue) -> Expr {
    use ast::Value as V;
    let value = |v: V| Expr::Value(v.with_empty_span());
    let num = |s: String| {
        if let Some(abs) = s.strip_prefix('-') {
            Expr::UnaryOp {
                op: ast::UnaryOperator::Minus,
                expr: Box::new(value(V::Number(abs.to_string(), false))),
            }
        } else {
            value(V::Number(s, false))
        }
    };
    let typed = |s: String, ty: &str| parse_expr(&format!("CAST({s} AS {ty})")).unwrap_or_else(|_| value(V::Null));
    match v {
        _ if v.is_null() => value(V::Null),
        ScalarValue::Boolean(Some(b)) => value(V::Boolean(*b)),
        ScalarValue::Int8(Some(i)) => num(i.to_string()),
        ScalarValue::Int16(Some(i)) => num(i.to_string()),
        ScalarValue::Int32(Some(i)) => num(i.to_string()),
        ScalarValue::Int64(Some(i)) => num(i.to_string()),
        ScalarValue::UInt8(Some(i)) => num(i.to_string()),
        ScalarValue::UInt16(Some(i)) => num(i.to_string()),
        ScalarValue::UInt32(Some(i)) => num(i.to_string()),
        ScalarValue::UInt64(Some(i)) if i64::try_from(*i).is_ok() => num(i.to_string()),
        ScalarValue::UInt64(Some(i)) => typed(format!("'{i}'"), "UBIGINT"),
        ScalarValue::Float32(Some(f)) => float(f64::from(*f), "FLOAT"),
        ScalarValue::Float64(Some(f)) => float(*f, "DOUBLE"),
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) | ScalarValue::Utf8View(Some(s)) => {
            value(V::SingleQuotedString(s.clone()))
        }
        ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) | ScalarValue::BinaryView(Some(b)) => {
            value(V::HexStringLiteral(b.iter().map(|x| format!("{x:02x}")).collect()))
        }
        other => value(V::SingleQuotedString(other.to_string())),
    }
}

fn float(f: f64, ty: &str) -> Expr {
    if f.is_finite() {
        // Debug formatting round-trips and always carries a `.` or exponent,
        // so DataFusion types it as a float, not an integer.
        let s = format!("{f:?}");
        let e = parse_expr(&s).unwrap_or_else(|_| Expr::Value(ast::Value::Null.with_empty_span()));
        if ty == "DOUBLE" {
            e
        } else {
            parse_expr(&format!("CAST({s} AS {ty})")).unwrap_or(e)
        }
    } else {
        let s = if f.is_nan() {
            "NaN"
        } else if f > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        };
        parse_expr(&format!("CAST('{s}' AS {ty})")).unwrap_or_else(|_| Expr::Value(ast::Value::Null.with_empty_span()))
    }
}

/// DuckDB → DataFusion rewrites (see the module docs).
pub fn rewrite(stmt: &mut Statement) {
    let _ = ast::visit_expressions_mut(stmt, |e| {
        rewrite_expr(e);
        ControlFlow::<()>::Continue(())
    });
}

fn rewrite_expr(e: &mut Expr) {
    match e {
        Expr::Subquery(q) => first_row_subquery(q),
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::Divide => {
                let l = std::mem::replace(left.as_mut(), Expr::Value(ast::Value::Null.with_empty_span()));
                **left = Expr::Cast {
                    kind: ast::CastKind::Cast,
                    expr: Box::new(Expr::Nested(Box::new(l))),
                    data_type: ast::DataType::Double(ast::ExactNumberInfo::None),
                    format: None,
                };
            }
            BinaryOperator::DuckIntegerDivide => {
                if let Ok(new) = parse_expr(&format!(
                    "CAST(floor(CAST(({left}) AS DOUBLE) / CAST(({right}) AS DOUBLE)) AS BIGINT)"
                )) {
                    *e = new;
                }
            }
            _ => {}
        },
        Expr::Function(f) => {
            let name = object_name(&f.name);
            match name.as_str() {
                "make_timestamp" if arg_count(&f.args) == 1 => {
                    f.name = ObjectName::from(vec![Ident::new("to_timestamp_micros")]);
                }
                "dayofweek" | "isodow" | "dayofyear" | "dayofmonth" | "weekofyear" => {
                    let part = match name.as_str() {
                        "dayofweek" => "dow",
                        "isodow" => "isodow",
                        "dayofyear" => "doy",
                        "dayofmonth" => "day",
                        _ => "week",
                    };
                    if let FunctionArguments::List(list) = &mut f.args {
                        list.args.insert(
                            0,
                            FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(
                                ast::Value::SingleQuotedString(part.into()).with_empty_span(),
                            ))),
                        );
                        f.name = ObjectName::from(vec![Ident::new("date_part")]);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// `(SELECT x FROM … ORDER BY k LIMIT 1)` → `(SELECT first_value(x ORDER BY k) FROM …)`.
fn first_row_subquery(q: &mut ast::Query) {
    let limit_one = match &q.limit_clause {
        Some(ast::LimitClause::LimitOffset {
            limit: Some(l),
            offset: None,
            limit_by,
        }) => limit_by.is_empty() && l.to_string() == "1",
        _ => false,
    };
    let Some(ast::OrderBy {
        kind: ast::OrderByKind::Expressions(order),
        interpolate: None,
    }) = &q.order_by
    else {
        return;
    };
    if !limit_one || q.with.is_some() || q.fetch.is_some() {
        return;
    }
    let ast::SetExpr::Select(select) = q.body.as_mut() else {
        return;
    };
    let grouped = !matches!(&select.group_by, ast::GroupByExpr::Expressions(g, m) if g.is_empty() && m.is_empty());
    if select.projection.len() != 1 || grouped || select.having.is_some() || select.distinct.is_some() {
        return;
    }
    let (value, alias) = match &select.projection[0] {
        ast::SelectItem::UnnamedExpr(e) => (e.clone(), None),
        ast::SelectItem::ExprWithAlias { expr, alias } => (expr.clone(), Some(alias.clone())),
        _ => return,
    };
    if contains_aggregate(&value) {
        return;
    }
    let keys = order.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
    let Ok(first) = parse_expr(&format!("first_value({value} ORDER BY {keys})")) else {
        return;
    };
    select.projection[0] = match alias {
        Some(alias) => ast::SelectItem::ExprWithAlias { expr: first, alias },
        None => ast::SelectItem::UnnamedExpr(first),
    };
    q.order_by = None;
    q.limit_clause = None;
}

fn contains_aggregate(e: &Expr) -> bool {
    const AGGREGATES: &[&str] = &[
        "count",
        "sum",
        "min",
        "max",
        "avg",
        "arg_max",
        "arg_min",
        "first_value",
        "last_value",
        "string_agg",
        "array_agg",
        "median",
        "stddev",
        "variance",
        "bool_and",
        "bool_or",
    ];
    let mut found = false;
    let mut e = e.clone();
    let _ = ast::visit_expressions_mut(&mut e, |x| {
        if let Expr::Function(f) = x {
            if AGGREGATES.contains(&object_name(&f.name).as_str()) {
                found = true;
            }
        }
        ControlFlow::<()>::Continue(())
    });
    found
}

fn arg_count(args: &FunctionArguments) -> usize {
    match args {
        FunctionArguments::List(l) => l.args.len(),
        _ => 0,
    }
}

/// Qualify bare column references in `e` with `table`, so they stay
/// unambiguous next to a joined relation with the same columns (`excluded`).
pub fn qualify(e: &mut Expr, table: &str, columns: &[String]) {
    let _ = ast::visit_expressions_mut(e, |x| {
        if let Expr::Identifier(i) = x {
            let name = ident(i);
            if columns.iter().any(|c| c.eq_ignore_ascii_case(&name)) {
                *x = Expr::CompoundIdentifier(vec![Ident::with_quote('"', table), i.clone()]);
            }
        }
        ControlFlow::<()>::Continue(())
    });
}

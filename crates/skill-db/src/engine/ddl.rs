// SPDX-License-Identifier: GPL-3.0-only
//! CREATE / DROP / ALTER for tables, indexes and sequences.

use datafusion::arrow::array::RecordBatch;
use datafusion::arrow::compute::concat_batches;
use datafusion::sql::sqlparser::ast::{
    self, AlterTableOperation, ColumnOption, CreateIndex, CreateTable, Expr, ObjectType, SequenceOptions, Statement,
    TableConstraint,
};

use super::catalog::{normalize_type, sql_type_of, ColumnDef, SeqDef, TableDef, UniqueDef};
use super::sql;
use super::storage::Op;
use super::{arrow, Database, Output, State};
use crate::Error;

fn index_columns(cols: &[ast::IndexColumn]) -> Result<Vec<String>, Error> {
    cols.iter()
        .map(|c| match &c.column.expr {
            Expr::Identifier(i) => Ok(sql::ident(i)),
            Expr::CompoundIdentifier(parts) => Ok(parts.last().map(sql::ident).unwrap_or_default()),
            other => Err(Error::Sql(format!("unsupported index expression {other}"))),
        })
        .collect()
}

fn int_option(e: &Expr) -> Result<i64, Error> {
    let s = e.to_string();
    s.trim()
        .parse::<i64>()
        .map_err(|_| Error::Sql(format!("expected an integer, got {s}")))
}

impl Database {
    pub(super) fn plan_ddl(&self, base: &State, stmt: Statement) -> Result<(Vec<Op>, Output), Error> {
        let none = || Ok((Vec::new(), Output::empty()));
        match stmt {
            Statement::CreateTable(ct) => self.create_table(base, ct),
            Statement::CreateIndex(ci) => create_index(base, ci),
            Statement::CreateSequence {
                if_not_exists,
                name,
                sequence_options,
                ..
            } => {
                let name = sql::object_name(&name);
                let exists = self
                    .seqs()
                    .map
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&name);
                if exists {
                    return if if_not_exists {
                        none()
                    } else {
                        Err(Error::Sql(format!(
                            "Catalog Error: Sequence with name {name} already exists!"
                        )))
                    };
                }
                let mut def = SeqDef { next: 1, increment: 1 };
                for opt in &sequence_options {
                    match opt {
                        SequenceOptions::StartWith(e, _) => def.next = int_option(e)?,
                        SequenceOptions::IncrementBy(e, _) => def.increment = int_option(e)?,
                        _ => {}
                    }
                }
                Ok((vec![Op::SeqCreate { name, def }], Output::empty()))
            }
            Statement::Drop {
                object_type,
                if_exists,
                names,
                ..
            } => {
                let mut ops = Vec::new();
                for n in &names {
                    let name = sql::object_name(n);
                    match object_type {
                        ObjectType::Table | ObjectType::View => match base.table(&name) {
                            Ok(t) => ops.push(Op::DropTable(t.def.name.clone())),
                            Err(e) if !if_exists => return Err(e),
                            Err(_) => {}
                        },
                        ObjectType::Index => {
                            let owner = base.tables.values().find(|t| t.def.has_index(&name));
                            match owner {
                                Some(t) => {
                                    let mut def = t.def.clone();
                                    def.indexes.retain(|i| !i.eq_ignore_ascii_case(&name));
                                    def.uniques
                                        .retain(|u| !u.name.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(&name)));
                                    ops.push(Op::SetDef(def));
                                }
                                None if !if_exists => {
                                    return Err(Error::Sql(format!(
                                        "Catalog Error: Index with name {name} does not exist!"
                                    )))
                                }
                                None => {}
                            }
                        }
                        ObjectType::Sequence => {
                            let exists = self
                                .seqs()
                                .map
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .contains_key(&name);
                            if exists {
                                ops.push(Op::SeqDrop(name));
                            } else if !if_exists {
                                return Err(Error::Sql(format!(
                                    "Catalog Error: Sequence with name {name} does not exist!"
                                )));
                            }
                        }
                        other => return Err(Error::Sql(format!("DROP {other} is not supported"))),
                    }
                }
                Ok((ops, Output::empty()))
            }
            Statement::AlterTable(at) => alter_table(self, base, at),
            other => Err(Error::Sql(format!(
                "Not implemented Error: {}",
                first_words(&other.to_string())
            ))),
        }
    }

    fn create_table(&self, base: &State, ct: CreateTable) -> Result<(Vec<Op>, Output), Error> {
        let name = sql::object_name(&ct.name);
        let mut ops = Vec::new();
        if let Ok(existing) = base.table(&name) {
            if ct.or_replace {
                ops.push(Op::DropTable(existing.def.name.clone()));
            } else if ct.if_not_exists {
                return Ok((Vec::new(), Output::empty()));
            } else {
                return Err(Error::Sql(format!(
                    "Catalog Error: Table with name {name} already exists!"
                )));
            }
        }
        let mut def = TableDef {
            name: name.clone(),
            columns: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
        };
        for c in &ct.columns {
            let cname = sql::ident(&c.name);
            let mut col = ColumnDef {
                name: cname.clone(),
                sql_type: normalize_type(&c.data_type.to_string()),
                not_null: false,
                default: None,
            };
            for opt in &c.options {
                match &opt.option {
                    ColumnOption::NotNull => col.not_null = true,
                    ColumnOption::Default(e) => col.default = Some(e.to_string()),
                    ColumnOption::PrimaryKey(_) => {
                        col.not_null = true;
                        def.uniques.push(UniqueDef {
                            name: None,
                            columns: vec![cname.clone()],
                            primary: true,
                        });
                    }
                    ColumnOption::Unique(_) => def.uniques.push(UniqueDef {
                        name: None,
                        columns: vec![cname.clone()],
                        primary: false,
                    }),
                    _ => {}
                }
            }
            def.columns.push(col);
        }
        for tc in &ct.constraints {
            match tc {
                TableConstraint::PrimaryKey(pk) => {
                    let cols = index_columns(&pk.columns)?;
                    for c in &cols {
                        if let Some(i) = def.column_index(c) {
                            def.columns[i].not_null = true;
                        }
                    }
                    def.uniques.push(UniqueDef {
                        name: None,
                        columns: cols,
                        primary: true,
                    });
                }
                TableConstraint::Unique(u) => def.uniques.push(UniqueDef {
                    name: None,
                    columns: index_columns(&u.columns)?,
                    primary: false,
                }),
                _ => {}
            }
        }
        for u in &def.uniques {
            for c in &u.columns {
                if def.column_index(c).is_none() {
                    return Err(Error::Sql(format!("Binder Error: key column {c} not found in {name}")));
                }
            }
        }
        // CREATE TABLE … AS SELECT
        let mut data = None;
        if let Some(q) = ct.query {
            let text = q.to_string();
            let ctx = self.context(base, &text, None)?;
            let out = self.query(&ctx, Statement::Query(q))?;
            if def.columns.is_empty() {
                def.columns = out
                    .schema
                    .fields()
                    .iter()
                    .map(|f| ColumnDef {
                        name: f.name().clone(),
                        sql_type: sql_type_of(f.data_type()),
                        not_null: false,
                        default: None,
                    })
                    .collect();
            }
            let batch = concat_batches(&out.schema, &out.batches).map_err(arrow)?;
            data = Some(super::dml::conform(&def, batch)?);
        }
        ops.push(Op::SetDef(def));
        if let Some(batch) = data {
            if batch.num_rows() > 0 {
                ops.push(Op::Append { table: name, batch });
            }
        }
        Ok((ops, Output::empty()))
    }
}

fn first_words(s: &str) -> String {
    s.split_whitespace().take(3).collect::<Vec<_>>().join(" ")
}

fn create_index(base: &State, ci: CreateIndex) -> Result<(Vec<Op>, Output), Error> {
    let table = base.table(&sql::object_name(&ci.table_name))?;
    let mut def = table.def.clone();
    let cols = index_columns(&ci.columns)?;
    for c in &cols {
        if def.column_index(c).is_none() {
            return Err(Error::Sql(format!(
                "Binder Error: Table \"{}\" does not have a column named \"{c}\"",
                def.name
            )));
        }
    }
    let name = ci
        .name
        .as_ref()
        .map_or_else(|| format!("{}_{}_idx", def.name, cols.join("_")), sql::object_name);
    if def.has_index(&name) {
        return if ci.if_not_exists {
            Ok((Vec::new(), Output::empty()))
        } else {
            Err(Error::Sql(format!(
                "Catalog Error: Index with name \"{name}\" already exists!"
            )))
        };
    }
    if ci.unique {
        def.uniques.push(UniqueDef {
            name: Some(name),
            columns: cols,
            primary: false,
        });
        // Existing rows must already satisfy it.
        let mut probe = table.as_ref().clone();
        probe.def = def.clone();
        probe.rebuild_keys()?;
    } else {
        def.indexes.push(name);
    }
    Ok((vec![Op::SetDef(def)], Output::empty()))
}

fn alter_table(db: &Database, base: &State, at: ast::AlterTable) -> Result<(Vec<Op>, Output), Error> {
    let name = sql::object_name(&at.name);
    let table = match base.table(&name) {
        Ok(t) => t.clone(),
        Err(_) if at.if_exists => return Ok((Vec::new(), Output::empty())),
        Err(e) => return Err(e),
    };
    let mut def = table.def.clone();
    let mut data = table.data()?;
    let mut ops = Vec::new();
    let mut new_name = None;
    for op in at.operations {
        match op {
            AlterTableOperation::AddColumn {
                if_not_exists,
                column_def,
                ..
            } => {
                let cname = sql::ident(&column_def.name);
                if def.column_index(&cname).is_some() {
                    if if_not_exists {
                        continue;
                    }
                    return Err(Error::Sql(format!(
                        "Catalog Error: Column with name {cname} already exists!"
                    )));
                }
                let mut col = ColumnDef {
                    name: cname,
                    sql_type: normalize_type(&column_def.data_type.to_string()),
                    not_null: false,
                    default: None,
                };
                for o in &column_def.options {
                    match &o.option {
                        ColumnOption::NotNull => col.not_null = true,
                        ColumnOption::Default(e) => col.default = Some(e.to_string()),
                        _ => {}
                    }
                }
                def.columns.push(col);
                let fill = db.default_values(base, &def, def.columns.len() - 1, data.num_rows())?;
                let mut cols = data.columns().to_vec();
                cols.push(fill);
                data = RecordBatch::try_new(def.schema(), cols).map_err(arrow)?;
            }
            AlterTableOperation::DropColumn {
                column_names,
                if_exists,
                ..
            } => {
                for n in column_names {
                    let n = sql::ident(&n);
                    let Some(i) = def.column_index(&n) else {
                        if if_exists {
                            continue;
                        }
                        return Err(Error::Sql(format!("Catalog Error: column {n} does not exist")));
                    };
                    def.columns.remove(i);
                    def.uniques
                        .retain(|u| !u.columns.iter().any(|c| c.eq_ignore_ascii_case(&n)));
                    let mut cols = data.columns().to_vec();
                    cols.remove(i);
                    data = RecordBatch::try_new(def.schema(), cols).map_err(arrow)?;
                }
            }
            AlterTableOperation::RenameColumn {
                old_column_name,
                new_column_name,
            } => {
                let old = sql::ident(&old_column_name);
                let new = sql::ident(&new_column_name);
                let i = def
                    .column_index(&old)
                    .ok_or_else(|| Error::Sql(format!("Catalog Error: column {old} does not exist")))?;
                def.columns[i].name = new.clone();
                for u in &mut def.uniques {
                    for c in &mut u.columns {
                        if c.eq_ignore_ascii_case(&old) {
                            *c = new.clone();
                        }
                    }
                }
                data = RecordBatch::try_new(def.schema(), data.columns().to_vec()).map_err(arrow)?;
            }
            AlterTableOperation::RenameTable { table_name } => {
                let n = match table_name {
                    ast::RenameTableNameKind::As(n) | ast::RenameTableNameKind::To(n) => sql::object_name(&n),
                };
                new_name = Some(n);
            }
            other => return Err(Error::Sql(format!("ALTER TABLE {other} is not supported"))),
        }
    }
    if let Some(n) = new_name {
        if base.table(&n).is_ok() {
            return Err(Error::Sql(format!(
                "Catalog Error: Table with name {n} already exists!"
            )));
        }
        ops.push(Op::DropTable(def.name.clone()));
        def.name = n;
        data = RecordBatch::try_new(def.schema(), data.columns().to_vec()).map_err(arrow)?;
    }
    let table_name = def.name.clone();
    ops.push(Op::SetDef(def));
    ops.push(Op::Replace {
        table: table_name,
        batch: data,
    });
    Ok((ops, Output::empty()))
}

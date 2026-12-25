// SPDX-License-Identifier: GPL-3.0-only
//! Table definitions: columns with their declared SQL type, defaults and
//! NOT NULL, plus unique keys. Serialized into `catalog.json` and WAL records.

use std::sync::Arc;

use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use serde::{Deserialize, Serialize};

/// One column as declared.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ColumnDef {
    pub name: String,
    /// The declared type, normalized to DuckDB's spelling (`BIGINT`, `VARCHAR`…).
    pub sql_type: String,
    pub not_null: bool,
    /// Default expression as SQL text.
    pub default: Option<String>,
}

impl ColumnDef {
    pub fn data_type(&self) -> DataType {
        data_type_of(&self.sql_type)
    }
}

/// A PRIMARY KEY or UNIQUE constraint (or unique index).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UniqueDef {
    /// Index name for `CREATE UNIQUE INDEX`, so `DROP INDEX` finds it.
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TableDef {
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub uniques: Vec<UniqueDef>,
    /// Names of plain (non-unique) indexes: kept only so `IF NOT EXISTS` and
    /// `DROP INDEX` behave; the data is in memory, scans need no index.
    #[serde(default)]
    pub indexes: Vec<String>,
}

impl TableDef {
    pub fn schema(&self) -> SchemaRef {
        Arc::new(Schema::new(
            self.columns
                .iter()
                .map(|c| Field::new(&c.name, c.data_type(), true))
                .collect::<Vec<_>>(),
        ))
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name.eq_ignore_ascii_case(name))
    }

    pub fn has_index(&self, name: &str) -> bool {
        self.indexes.iter().any(|i| i.eq_ignore_ascii_case(name))
            || self
                .uniques
                .iter()
                .any(|u| u.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)))
    }
}

/// A sequence: `nextval` returns `next`, then advances by `increment`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SeqDef {
    pub next: i64,
    pub increment: i64,
}

/// DuckDB's name for a declared type (what `information_schema` reports).
pub fn normalize_type(declared: &str) -> String {
    let t = declared.trim().to_ascii_uppercase();
    if let Some(inner) = t.strip_suffix("[]") {
        return format!("{}[]", normalize_type(inner));
    }
    let base = t.split('(').next().unwrap_or(&t).trim();
    match base {
        "BIGINT" | "INT8" | "LONG" | "INT64" | "HUGEINT" => "BIGINT",
        "INTEGER" | "INT" | "INT4" | "SIGNED" | "INT32" | "MEDIUMINT" => "INTEGER",
        "SMALLINT" | "INT2" | "SHORT" | "INT16" => "SMALLINT",
        "TINYINT" | "INT1" => "TINYINT",
        "UBIGINT" => "UBIGINT",
        "UINTEGER" => "UINTEGER",
        "USMALLINT" => "USMALLINT",
        "UTINYINT" => "UTINYINT",
        "DOUBLE" | "DOUBLE PRECISION" | "FLOAT8" | "NUMERIC" | "DECIMAL" => "DOUBLE",
        "REAL" | "FLOAT" | "FLOAT4" => "FLOAT",
        "BOOLEAN" | "BOOL" | "LOGICAL" => "BOOLEAN",
        "BLOB" | "BYTEA" | "BINARY" | "VARBINARY" => "BLOB",
        "JSON" => "JSON",
        "TIMESTAMP" | "DATETIME" => "TIMESTAMP",
        "DATE" => "DATE",
        // VARCHAR, TEXT, STRING, CHAR, UUID and anything unknown: text.
        _ => "VARCHAR",
    }
    .to_string()
}

/// Arrow type for a normalized SQL type.
pub fn data_type_of(sql_type: &str) -> DataType {
    if let Some(inner) = sql_type.strip_suffix("[]") {
        return DataType::List(Arc::new(Field::new_list_field(data_type_of(inner), true)));
    }
    match sql_type {
        "BIGINT" => DataType::Int64,
        "INTEGER" => DataType::Int32,
        "SMALLINT" => DataType::Int16,
        "TINYINT" => DataType::Int8,
        "UBIGINT" => DataType::UInt64,
        "UINTEGER" => DataType::UInt32,
        "USMALLINT" => DataType::UInt16,
        "UTINYINT" => DataType::UInt8,
        "DOUBLE" => DataType::Float64,
        "FLOAT" => DataType::Float32,
        "BOOLEAN" => DataType::Boolean,
        "BLOB" => DataType::Binary,
        "TIMESTAMP" => DataType::Timestamp(TimeUnit::Microsecond, None),
        "DATE" => DataType::Date32,
        _ => DataType::Utf8,
    }
}

/// SQL type for an Arrow type (for `CREATE TABLE … AS SELECT` and imports).
pub fn sql_type_of(data_type: &DataType) -> String {
    match data_type {
        DataType::Int64 => "BIGINT",
        DataType::Int32 => "INTEGER",
        DataType::Int16 => "SMALLINT",
        DataType::Int8 => "TINYINT",
        DataType::UInt64 => "UBIGINT",
        DataType::UInt32 => "UINTEGER",
        DataType::UInt16 => "USMALLINT",
        DataType::UInt8 => "UTINYINT",
        DataType::Float64 | DataType::Decimal128(..) | DataType::Decimal256(..) => "DOUBLE",
        DataType::Float32 | DataType::Float16 => "FLOAT",
        DataType::Boolean => "BOOLEAN",
        DataType::Binary | DataType::LargeBinary | DataType::BinaryView | DataType::FixedSizeBinary(_) => "BLOB",
        DataType::Timestamp(..) => "TIMESTAMP",
        DataType::Date32 | DataType::Date64 => "DATE",
        DataType::List(f) | DataType::LargeList(f) | DataType::FixedSizeList(f, _) => {
            return format!("{}[]", sql_type_of(f.data_type()))
        }
        _ => "VARCHAR",
    }
    .to_string()
}

// SPDX-License-Identifier: GPL-3.0-only
//! SQL values crossing the API: [`ToSql`] for parameters, [`FromSql`] for
//! [`crate::Row::get`]. Named like the duckdb-rs types the stores were written
//! against, so store code reads the same.

use datafusion::arrow::array::{Array, ArrayRef, AsArray};
use datafusion::arrow::datatypes::{self as dt, DataType};
use datafusion::common::ScalarValue;

use crate::Error;

/// An owned SQL value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Boolean(bool),
    TinyInt(i8),
    SmallInt(i16),
    Int(i32),
    BigInt(i64),
    UTinyInt(u8),
    USmallInt(u16),
    UInt(u32),
    UBigInt(u64),
    Float(f32),
    Double(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    pub(crate) fn to_scalar(&self) -> ScalarValue {
        match self {
            Value::Null => ScalarValue::Null,
            Value::Boolean(b) => ScalarValue::Boolean(Some(*b)),
            Value::TinyInt(v) => ScalarValue::Int8(Some(*v)),
            Value::SmallInt(v) => ScalarValue::Int16(Some(*v)),
            Value::Int(v) => ScalarValue::Int32(Some(*v)),
            Value::BigInt(v) => ScalarValue::Int64(Some(*v)),
            Value::UTinyInt(v) => ScalarValue::UInt8(Some(*v)),
            Value::USmallInt(v) => ScalarValue::UInt16(Some(*v)),
            Value::UInt(v) => ScalarValue::UInt32(Some(*v)),
            Value::UBigInt(v) => ScalarValue::UInt64(Some(*v)),
            Value::Float(v) => ScalarValue::Float32(Some(*v)),
            Value::Double(v) => ScalarValue::Float64(Some(*v)),
            Value::Text(s) => ScalarValue::Utf8(Some(s.clone())),
            Value::Blob(b) => ScalarValue::Binary(Some(b.clone())),
        }
    }

    /// The value at `row` of `array`. Types the stores never declare come back
    /// as their text form rather than failing the whole row.
    pub(crate) fn from_array(array: &ArrayRef, row: usize) -> Value {
        if array.is_null(row) {
            return Value::Null;
        }
        match array.data_type() {
            DataType::Null => Value::Null,
            DataType::Boolean => Value::Boolean(array.as_boolean().value(row)),
            DataType::Int8 => Value::TinyInt(array.as_primitive::<dt::Int8Type>().value(row)),
            DataType::Int16 => Value::SmallInt(array.as_primitive::<dt::Int16Type>().value(row)),
            DataType::Int32 => Value::Int(array.as_primitive::<dt::Int32Type>().value(row)),
            DataType::Int64 => Value::BigInt(array.as_primitive::<dt::Int64Type>().value(row)),
            DataType::UInt8 => Value::UTinyInt(array.as_primitive::<dt::UInt8Type>().value(row)),
            DataType::UInt16 => Value::USmallInt(array.as_primitive::<dt::UInt16Type>().value(row)),
            DataType::UInt32 => Value::UInt(array.as_primitive::<dt::UInt32Type>().value(row)),
            DataType::UInt64 => Value::UBigInt(array.as_primitive::<dt::UInt64Type>().value(row)),
            DataType::Float16 => Value::Float(array.as_primitive::<dt::Float16Type>().value(row).to_f32()),
            DataType::Float32 => Value::Float(array.as_primitive::<dt::Float32Type>().value(row)),
            DataType::Float64 => Value::Double(array.as_primitive::<dt::Float64Type>().value(row)),
            DataType::Utf8 => Value::Text(array.as_string::<i32>().value(row).to_owned()),
            DataType::LargeUtf8 => Value::Text(array.as_string::<i64>().value(row).to_owned()),
            DataType::Utf8View => Value::Text(array.as_string_view().value(row).to_owned()),
            DataType::Binary => Value::Blob(array.as_binary::<i32>().value(row).to_vec()),
            DataType::LargeBinary => Value::Blob(array.as_binary::<i64>().value(row).to_vec()),
            DataType::BinaryView => Value::Blob(array.as_binary_view().value(row).to_vec()),
            DataType::FixedSizeBinary(_) => Value::Blob(array.as_fixed_size_binary().value(row).to_vec()),
            DataType::Decimal128(_, s) => {
                let v = array.as_primitive::<dt::Decimal128Type>().value(row);
                if *s == 0 {
                    i64::try_from(v).map_or(Value::Double(v as f64), Value::BigInt)
                } else {
                    Value::Double(v as f64 / 10f64.powi(i32::from(*s)))
                }
            }
            _ => match ScalarValue::try_from_array(array, row) {
                Ok(s) => Value::Text(s.to_string()),
                Err(_) => Value::Null,
            },
        }
    }
}

macro_rules! value_from {
    ($($t:ty => $v:ident),* $(,)?) => {$(
        impl From<$t> for Value {
            fn from(x: $t) -> Value {
                Value::$v(x.into())
            }
        }
    )*};
}
value_from!(bool => Boolean, i8 => TinyInt, i16 => SmallInt, i32 => Int, i64 => BigInt, u8 => UTinyInt,
    u16 => USmallInt, u32 => UInt, u64 => UBigInt, f32 => Float, f64 => Double, String => Text, Vec<u8> => Blob);

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Text(s.to_owned())
    }
}

impl From<&[u8]> for Value {
    fn from(b: &[u8]) -> Value {
        Value::Blob(b.to_vec())
    }
}

impl From<usize> for Value {
    fn from(x: usize) -> Value {
        Value::UBigInt(x as u64)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(x: Option<T>) -> Value {
        x.map_or(Value::Null, Into::into)
    }
}

/// A borrowed view of a value, as duckdb-rs hands to [`FromSql`].
pub type ValueRef<'a> = &'a Value;

/// A type usable as a statement parameter.
pub trait ToSql {
    fn to_sql(&self) -> Value;
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self) -> Value {
        (**self).to_sql()
    }
}

impl<T: ToSql + ?Sized> ToSql for Box<T> {
    fn to_sql(&self) -> Value {
        (**self).to_sql()
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self) -> Value {
        self.as_ref().map_or(Value::Null, ToSql::to_sql)
    }
}

impl ToSql for Value {
    fn to_sql(&self) -> Value {
        self.clone()
    }
}

impl ToSql for str {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_owned())
    }
}

impl ToSql for String {
    fn to_sql(&self) -> Value {
        Value::Text(self.clone())
    }
}

impl ToSql for std::borrow::Cow<'_, str> {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string())
    }
}

impl ToSql for [u8] {
    fn to_sql(&self) -> Value {
        Value::Blob(self.to_vec())
    }
}

impl ToSql for Vec<u8> {
    fn to_sql(&self) -> Value {
        Value::Blob(self.clone())
    }
}

impl<const N: usize> ToSql for [u8; N] {
    fn to_sql(&self) -> Value {
        Value::Blob(self.to_vec())
    }
}

impl ToSql for bool {
    fn to_sql(&self) -> Value {
        Value::Boolean(*self)
    }
}

macro_rules! to_sql_num {
    ($($t:ty => $v:ident),* $(,)?) => {$(
        impl ToSql for $t {
            fn to_sql(&self) -> Value {
                Value::$v((*self).into())
            }
        }
    )*};
}
to_sql_num!(i8 => TinyInt, i16 => SmallInt, i32 => Int, i64 => BigInt, u8 => UTinyInt, u16 => USmallInt,
    u32 => UInt, u64 => UBigInt, f32 => Float, f64 => Double);

impl ToSql for usize {
    fn to_sql(&self) -> Value {
        Value::UBigInt(*self as u64)
    }
}

impl ToSql for isize {
    fn to_sql(&self) -> Value {
        Value::BigInt(*self as i64)
    }
}

impl ToSql for serde_json::Value {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string())
    }
}

/// A type [`crate::Row::get`] can produce.
pub trait FromSql: Sized {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error>;
}

fn mismatch<T>(value: &Value) -> Error {
    Error::InvalidType(format!("cannot convert {value:?} to {}", std::any::type_name::<T>()))
}

fn as_i128(value: &Value) -> Option<i128> {
    Some(match value {
        Value::Boolean(b) => i128::from(*b),
        Value::TinyInt(v) => i128::from(*v),
        Value::SmallInt(v) => i128::from(*v),
        Value::Int(v) => i128::from(*v),
        Value::BigInt(v) => i128::from(*v),
        Value::UTinyInt(v) => i128::from(*v),
        Value::USmallInt(v) => i128::from(*v),
        Value::UInt(v) => i128::from(*v),
        Value::UBigInt(v) => i128::from(*v),
        // As duckdb-rs reads them: floats truncated toward zero (NaN or out
        // of range is an error), integer text parsed.
        Value::Float(f) => float_to_i128(f64::from(*f))?,
        Value::Double(f) => float_to_i128(*f)?,
        Value::Text(t) => t.parse::<i128>().ok()?,
        _ => return None,
    })
}

fn float_to_i128(f: f64) -> Option<i128> {
    (f.is_finite() && f.abs() < 1.7e38).then_some(f.trunc() as i128)
}

macro_rules! from_sql_int {
    ($($t:ty),*) => {$(
        impl FromSql for $t {
            fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
                let v = as_i128(value).ok_or_else(|| mismatch::<$t>(value))?;
                <$t>::try_from(v).map_err(|_| Error::IntegralValueOutOfRange(v))
            }
        }
    )*};
}
from_sql_int!(i8, i16, i32, i64, u8, u16, u32, u64, usize, isize, i128);

impl FromSql for f64 {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        match value {
            Value::Float(f) => Ok(f64::from(*f)),
            Value::Double(f) => Ok(*f),
            Value::Text(t) => t.trim().parse::<f64>().map_err(|_| mismatch::<f64>(value)),
            v => as_i128(v).map(|i| i as f64).ok_or_else(|| mismatch::<f64>(v)),
        }
    }
}

impl FromSql for f32 {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        f64::column_result(value).map(|f| f as f32)
    }
}

impl FromSql for bool {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        match value {
            Value::Boolean(b) => Ok(*b),
            v => as_i128(v).map(|i| i != 0).ok_or_else(|| mismatch::<bool>(v)),
        }
    }
}

impl FromSql for String {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        match value {
            Value::Text(s) => Ok(s.clone()),
            Value::Null => Err(mismatch::<String>(value)),
            Value::Blob(b) => String::from_utf8(b.clone()).map_err(|_| mismatch::<String>(value)),
            Value::Boolean(b) => Ok(b.to_string()),
            Value::Float(f) => Ok(f.to_string()),
            Value::Double(f) => Ok(f.to_string()),
            v => as_i128(v).map(|i| i.to_string()).ok_or_else(|| mismatch::<String>(v)),
        }
    }
}

impl FromSql for Vec<u8> {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        match value {
            Value::Blob(b) => Ok(b.clone()),
            Value::Text(s) => Ok(s.as_bytes().to_vec()),
            v => Err(mismatch::<Vec<u8>>(v)),
        }
    }
}

impl FromSql for Value {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        Ok(value.clone())
    }
}

impl FromSql for serde_json::Value {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        match value {
            Value::Text(s) => serde_json::from_str(s).map_err(|e| Error::InvalidType(e.to_string())),
            Value::Null => Ok(serde_json::Value::Null),
            Value::Boolean(b) => Ok(serde_json::Value::Bool(*b)),
            Value::Double(f) => Ok(serde_json::json!(f)),
            Value::Float(f) => Ok(serde_json::json!(f)),
            v => as_i128(v)
                .and_then(|i| i64::try_from(i).ok())
                .map(|i| serde_json::json!(i))
                .ok_or_else(|| mismatch::<serde_json::Value>(v)),
        }
    }
}

impl<T: FromSql> FromSql for Option<T> {
    fn column_result(value: ValueRef<'_>) -> Result<Self, Error> {
        match value {
            Value::Null => Ok(None),
            v => T::column_result(v).map(Some),
        }
    }
}

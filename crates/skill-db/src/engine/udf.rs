// SPDX-License-Identifier: GPL-3.0-only
//! DuckDB functions the stores use that DataFusion lacks: `nextval`,
//! `arg_max`, `json_extract`, `json_extract_string`, `json_valid`.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use datafusion::arrow::array::{Array, ArrayRef, AsArray, BooleanArray, Int64Array, StringArray};
use datafusion::arrow::compute::cast;
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{exec_err, Result, ScalarValue};
use datafusion::logical_expr::function::{AccumulatorArgs, StateFieldsArgs};
use datafusion::logical_expr::{
    Accumulator, AggregateUDF, AggregateUDFImpl, ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl,
    Signature, Volatility,
};
use datafusion::prelude::SessionContext;

use super::catalog::SeqDef;

/// The sequences of one database, shared by every query against it. Not
/// transactional, as in DuckDB: a value drawn inside a rolled-back
/// transaction stays used.
#[derive(Debug, Default)]
pub struct Sequences {
    pub map: Mutex<HashMap<String, SeqDef>>,
    /// Set by `nextval`; the engine logs current values after the statement.
    pub dirty: std::sync::atomic::AtomicBool,
}

impl Sequences {
    pub fn next(&self, name: &str) -> Result<i64> {
        let mut map = self.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(seq) = map.get_mut(name) else {
            return exec_err!("Catalog Error: Sequence with name {name} does not exist!");
        };
        let v = seq.next;
        seq.next += seq.increment;
        self.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(v)
    }
}

pub fn register(ctx: &SessionContext, seqs: &Arc<Sequences>) {
    ctx.register_udf(ScalarUDF::new_from_impl(NextVal {
        seqs: seqs.clone(),
        signature: Signature::any(1, Volatility::Volatile),
    }));
    for (name, kind) in [
        ("json_extract", JsonFn::Extract),
        ("json_extract_string", JsonFn::ExtractString),
        ("json_valid", JsonFn::Valid),
    ] {
        let arity = if matches!(kind, JsonFn::Valid) { 1 } else { 2 };
        ctx.register_udf(ScalarUDF::new_from_impl(Json {
            name,
            kind,
            signature: Signature::any(arity, Volatility::Immutable),
        }));
    }
    ctx.register_udaf(AggregateUDF::new_from_impl(ArgMax {
        signature: Signature::any(2, Volatility::Immutable),
    }));
}

// ── nextval ──────────────────────────────────────────────────────────────────

#[derive(Debug)]
struct NextVal {
    seqs: Arc<Sequences>,
    signature: Signature,
}

impl PartialEq for NextVal {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.seqs, &other.seqs)
    }
}
impl Eq for NextVal {}
impl Hash for NextVal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.seqs) as usize).hash(state);
    }
}

impl ScalarUDFImpl for NextVal {
    fn name(&self) -> &str {
        "nextval"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Int64)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let n = args.number_rows.max(1);
        let names = strings(&args.args[0], n)?;
        let mut out = Vec::with_capacity(n);
        for name in names.iter() {
            match name {
                Some(name) => out.push(Some(self.seqs.next(&name.to_ascii_lowercase())?)),
                None => out.push(None),
            }
        }
        Ok(ColumnarValue::Array(Arc::new(Int64Array::from(out))))
    }
}

fn strings(arg: &ColumnarValue, n: usize) -> Result<StringArray> {
    let array = arg.to_array(n)?;
    let array = cast(&array, &DataType::Utf8)?;
    Ok(array.as_string::<i32>().clone())
}

// ── JSON ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum JsonFn {
    Extract,
    ExtractString,
    Valid,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Json {
    name: &'static str,
    kind: JsonFn,
    signature: Signature,
}

impl ScalarUDFImpl for Json {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(match self.kind {
            JsonFn::Valid => DataType::Boolean,
            _ => DataType::Utf8,
        })
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let n = args.number_rows.max(1);
        let docs = strings(&args.args[0], n)?;
        if self.kind == JsonFn::Valid {
            let out: BooleanArray = docs
                .iter()
                .map(|d| d.map(|d| serde_json::from_str::<serde_json::Value>(d).is_ok()))
                .collect();
            return Ok(ColumnarValue::Array(Arc::new(out)));
        }
        let paths = strings(&args.args[1], n)?;
        let out: StringArray = docs
            .iter()
            .zip(paths.iter())
            .map(|(d, p)| {
                let v: serde_json::Value = serde_json::from_str(d?).ok()?;
                let found = json_path(&v, p?)?;
                match (self.kind, found) {
                    (_, serde_json::Value::Null) => None,
                    (JsonFn::ExtractString, serde_json::Value::String(s)) => Some(s.clone()),
                    (_, other) => Some(other.to_string()),
                }
            })
            .collect();
        Ok(ColumnarValue::Array(Arc::new(out)))
    }
}

/// DuckDB JSON paths: `$.a.b[0]`, `$["a b"]`, `/a/b` (JSON pointer), or a
/// bare key.
fn json_path<'a>(v: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    if path.starts_with('/') {
        return v.pointer(path);
    }
    let Some(rest) = path.strip_prefix('$') else {
        return v.get(path);
    };
    let mut cur = v;
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'.' => {
                i += 1;
                let (key, next) = if b.get(i) == Some(&b'"') {
                    let end = rest[i + 1..].find('"')? + i + 1;
                    (&rest[i + 1..end], end + 1)
                } else {
                    let end = rest[i..].find(['.', '[']).map_or(rest.len(), |e| e + i);
                    (&rest[i..end], end)
                };
                cur = cur.get(key)?;
                i = next;
            }
            b'[' => {
                let end = rest[i..].find(']')? + i;
                let inner = rest[i + 1..end].trim();
                cur = if let Some(q) = inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    cur.get(q)?
                } else if let Some(back) = inner.strip_prefix("#-") {
                    let arr = cur.as_array()?;
                    arr.get(arr.len().checked_sub(back.parse::<usize>().ok()?)?)?
                } else {
                    cur.get(inner.parse::<usize>().ok()?)?
                };
                i = end + 1;
            }
            _ => return None,
        }
    }
    Some(cur)
}

// ── arg_max ──────────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq, Hash)]
struct ArgMax {
    signature: Signature,
}

impl AggregateUDFImpl for ArgMax {
    fn name(&self) -> &str {
        "arg_max"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
        Ok(arg_types[0].clone())
    }
    fn accumulator(&self, acc_args: AccumulatorArgs) -> Result<Box<dyn Accumulator>> {
        Ok(Box::new(ArgMaxAcc {
            value_type: acc_args.return_field.data_type().clone(),
            key_type: acc_args.expr_fields.get(1).map(|f| f.data_type().clone()),
            best: None,
        }))
    }
    fn state_fields(&self, args: StateFieldsArgs) -> Result<Vec<FieldRef>> {
        let key_type = args
            .input_fields
            .get(1)
            .map_or(DataType::Null, |f| f.data_type().clone());
        Ok(vec![
            Arc::new(Field::new("value", args.return_field.data_type().clone(), true)),
            Arc::new(Field::new("key", key_type, true)),
        ])
    }
}

#[derive(Debug)]
struct ArgMaxAcc {
    value_type: DataType,
    key_type: Option<DataType>,
    best: Option<(ScalarValue, ScalarValue)>,
}

impl ArgMaxAcc {
    fn take(&mut self, values: &ArrayRef, keys: &ArrayRef) -> Result<()> {
        self.key_type.get_or_insert_with(|| keys.data_type().clone());
        for i in 0..keys.len() {
            if keys.is_null(i) {
                continue;
            }
            let key = ScalarValue::try_from_array(keys, i)?;
            let better = match &self.best {
                None => true,
                Some((k, _)) => key.partial_cmp(k).is_some_and(|o| o.is_gt()),
            };
            if better {
                self.best = Some((key, ScalarValue::try_from_array(values, i)?));
            }
        }
        Ok(())
    }
}

impl Accumulator for ArgMaxAcc {
    fn update_batch(&mut self, values: &[ArrayRef]) -> Result<()> {
        self.take(&values[0], &values[1])
    }
    fn merge_batch(&mut self, states: &[ArrayRef]) -> Result<()> {
        self.take(&states[0], &states[1])
    }
    fn evaluate(&mut self) -> Result<ScalarValue> {
        match &self.best {
            Some((_, v)) => Ok(v.clone()),
            None => ScalarValue::try_from(&self.value_type),
        }
    }
    fn state(&mut self) -> Result<Vec<ScalarValue>> {
        match &self.best {
            Some((k, v)) => Ok(vec![v.clone(), k.clone()]),
            None => Ok(vec![
                ScalarValue::try_from(&self.value_type)?,
                ScalarValue::try_from(self.key_type.as_ref().unwrap_or(&DataType::Null))?,
            ]),
        }
    }
    fn size(&self) -> usize {
        std::mem::size_of_val(self) + self.best.as_ref().map_or(0, |(k, v)| k.size() + v.size())
    }
}

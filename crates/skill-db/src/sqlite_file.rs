//! An old `*.sqlite` store's tables, read straight from the file (and its
//! `-wal`): all the one-time import of the pre-DuckDB stores needs, in Rust,
//! with no SQLite library (which is C) to build.
//!
//! Read-only, rowid tables only, as the format is documented at
//! <https://www.sqlite.org/fileformat2.html>: the header, table b-trees,
//! records with their overflow pages, and the write-ahead log's committed
//! frames (a store the old app was killed in still has them there).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{bail, ensure, Context};

/// A value as SQLite stores it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Null,
    Int(i64),
    Real(f64),
    /// UTF-8 (converted, when the file is UTF-16).
    Text(Vec<u8>),
    Blob(Vec<u8>),
}

/// A table's column: its name, whether it is the rowid by another name
/// (`INTEGER PRIMARY KEY`, stored as NULL), whether its type is a real's
/// (SQLite keeps a whole number there as an integer, read back as a real),
/// and what a row written before it was added (`ALTER TABLE … ADD COLUMN`)
/// reads as.
#[derive(Debug, Clone)]
pub(crate) struct Column {
    pub name: String,
    rowid: bool,
    real: bool,
    default: Value,
}

#[derive(Debug, Clone)]
pub(crate) struct Table {
    pub columns: Vec<Column>,
    root: u32,
}

/// An open store.
pub(crate) struct SqliteFile {
    file: std::fs::File,
    page_size: usize,
    /// The page size less the bytes each page keeps for extensions.
    usable: usize,
    /// How many pages the database has.
    pages: u32,
    /// The log, and where in it each page it has a newer copy of (as
    /// committed) is: read when wanted, not held.
    wal: Option<(std::fs::File, HashMap<u32, u64>)>,
    /// Text in UTF-16 (little- or big-endian), not UTF-8.
    utf16: Option<bool>,
}

impl SqliteFile {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        let len = file.metadata()?.len();
        let mut header = [0u8; 100];
        let main_header = if len >= 100 {
            file.read_exact(&mut header)?;
            ensure!(&header[..16] == b"SQLite format 3\0", "not a SQLite file");
            Some(header)
        } else {
            None
        };
        let mut wal_path = path.as_os_str().to_os_string();
        wal_path.push("-wal");
        let wal = read_wal(Path::new(&wal_path))?;
        // The page size from the main file's header, or the log's when the
        // main file is still empty.
        let page_size = match (&main_header, &wal) {
            (Some(h), _) => match u16::from_be_bytes([h[16], h[17]]) {
                1 => 65536,
                n => n as usize,
            },
            (None, Some(w)) => w.page_size,
            (None, None) => bail!("empty SQLite file"),
        };
        ensure!(
            page_size.is_power_of_two() && (512..=65536).contains(&page_size),
            "page size {page_size}"
        );
        let mut me = Self {
            file,
            page_size,
            usable: page_size,
            pages: (len / page_size as u64) as u32,
            wal: None,
            utf16: None,
        };
        if let Some(w) = wal {
            ensure!(w.page_size == page_size, "the log's page size differs");
            me.wal = Some((w.file, w.pages));
            if let Some(n) = w.db_pages {
                me.pages = n;
            }
        }
        // Page 1 (newest copy) holds the header to go by.
        let p1 = me.page(1)?.into_owned();
        me.usable = page_size - p1[20] as usize;
        let in_header = u32::from_be_bytes([p1[28], p1[29], p1[30], p1[31]]);
        // (the header's count is good while its two change counters agree)
        if in_header > 0 && p1[24..28] == p1[92..96] {
            me.pages = in_header;
        }
        me.utf16 = match u32::from_be_bytes([p1[56], p1[57], p1[58], p1[59]]) {
            0 | 1 => None,
            2 => Some(true),
            3 => Some(false),
            e => bail!("text encoding {e}"),
        };
        ensure!(me.usable >= 480, "usable page size {}", me.usable);
        Ok(me)
    }

    /// Page `n` (from 1), the log's copy when it has one.
    fn page(&mut self, n: u32) -> anyhow::Result<std::borrow::Cow<'_, [u8]>> {
        ensure!(n >= 1 && n <= self.pages.max(1), "page {n} of {}", self.pages);
        let mut buf = vec![0u8; self.page_size];
        let (file, at) = match &mut self.wal {
            Some((log, pages)) if pages.contains_key(&n) => (log, pages[&n]),
            _ => (&mut self.file, u64::from(n - 1) * self.page_size as u64),
        };
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut buf).with_context(|| format!("read page {n}"))?;
        Ok(std::borrow::Cow::Owned(buf))
    }

    /// The table `name` (as `sqlite_master` has it), if there is one.
    pub fn table(&mut self, name: &str) -> anyhow::Result<Option<Table>> {
        let mut found = None;
        self.each_row(1, &mut |_, row| {
            // (type, name, tbl_name, rootpage, sql)
            if let [Value::Text(kind), Value::Text(n), _, Value::Int(root), Value::Text(sql), ..] = row.as_slice() {
                if kind == b"table" && n.eq_ignore_ascii_case(name.as_bytes()) {
                    found = Some((*root, String::from_utf8_lossy(sql).into_owned()));
                }
            }
            Ok(())
        })?;
        let Some((root, sql)) = found else { return Ok(None) };
        let columns = columns_of(&sql).with_context(|| format!("schema of {name}: {sql}"))?;
        Ok(Some(Table {
            columns,
            root: u32::try_from(root).context("root page")?,
        }))
    }

    /// Each row of `table` in rowid order, a value a column.
    pub fn rows(&mut self, table: &Table, f: &mut dyn FnMut(Vec<Value>) -> anyhow::Result<()>) -> anyhow::Result<()> {
        self.each_row(table.root, &mut |rowid, mut values| {
            values.truncate(table.columns.len());
            for (i, c) in table.columns.iter().enumerate() {
                if c.rowid {
                    // (stored as NULL: the rowid is the value)
                    match values.get_mut(i) {
                        Some(v) => *v = Value::Int(rowid),
                        None => values.push(Value::Int(rowid)),
                    }
                } else if i >= values.len() {
                    values.push(c.default.clone());
                }
                if let (true, Some(Value::Int(n))) = (c.real, values.get(i)) {
                    values[i] = Value::Real(*n as f64);
                }
            }
            f(values)
        })
    }

    /// Each cell of the table b-tree at `root`, in order: its rowid and
    /// its record's values.
    fn each_row(&mut self, root: u32, f: &mut dyn FnMut(i64, Vec<Value>) -> anyhow::Result<()>) -> anyhow::Result<()> {
        // (a stack, not recursion; a b-tree page is seen once)
        let mut todo = vec![root];
        let mut seen = 0u32;
        while let Some(n) = todo.pop() {
            seen += 1;
            ensure!(seen <= self.pages, "b-tree loops");
            let page = self.page(n)?.into_owned();
            let at = if n == 1 { 100 } else { 0 };
            let kind = page[at];
            let cells = u16::from_be_bytes([page[at + 3], page[at + 4]]) as usize;
            match kind {
                // Interior: each cell's left child, then the rightmost (on
                // the stack in reverse, to come off in order).
                0x05 => {
                    let right = be32(&page, at + 8)?;
                    let mut children = Vec::with_capacity(cells + 1);
                    for i in 0..cells {
                        let cell = be16(&page, at + 12 + 2 * i)? as usize;
                        children.push(be32(&page, cell)?);
                    }
                    children.push(right);
                    todo.extend(children.into_iter().rev());
                }
                0x0D => {
                    for i in 0..cells {
                        let cell = be16(&page, at + 8 + 2 * i)? as usize;
                        let (size, a) = varint(&page, cell)?;
                        let (rowid, b) = varint(&page, cell + a)?;
                        let payload = self.payload(&page, cell + a + b, size as usize)?;
                        f(rowid, self.record(&payload)?)?;
                    }
                }
                0x02 | 0x0A => bail!("an index b-tree where a table's was (WITHOUT ROWID?)"),
                k => bail!("page {n}: b-tree page kind {k:#x}"),
            }
        }
        Ok(())
    }

    /// A cell's payload of `size` bytes from `at` on `page`, with what
    /// spilled to overflow pages.
    fn payload(&mut self, page: &[u8], at: usize, size: usize) -> anyhow::Result<Vec<u8>> {
        let u = self.usable;
        let x = u - 35;
        let local = if size <= x {
            size
        } else {
            let m = (u - 12) * 32 / 255 - 23;
            let k = m + (size - m) % (u - 4);
            if k <= x {
                k
            } else {
                m
            }
        };
        let mut out = page.get(at..at + local).context("cell past its page")?.to_vec();
        if local < size {
            let mut next = be32(page, at + local)?;
            let mut hops = 0u32;
            while out.len() < size {
                hops += 1;
                ensure!(next != 0 && hops <= self.pages, "overflow chain broken");
                let p = self.page(next)?;
                let take = (size - out.len()).min(u - 4);
                out.extend_from_slice(&p[4..4 + take]);
                next = be32(&p, 0)?;
            }
        }
        Ok(out)
    }

    /// A record's values.
    fn record(&self, rec: &[u8]) -> anyhow::Result<Vec<Value>> {
        let (header_len, mut h) = varint(rec, 0)?;
        let header_len = header_len as usize;
        let mut body = header_len;
        let mut values = Vec::new();
        while h < header_len {
            let (t, n) = varint(rec, h)?;
            h += n;
            let (value, len) = match t {
                0 => (Value::Null, 0),
                1..=6 => {
                    let len = [0, 1, 2, 3, 4, 6, 8][t as usize];
                    let b = rec.get(body..body + len).context("record cut short")?;
                    // (big-endian, two's complement, sign-extended)
                    let mut v = if b[0] & 0x80 != 0 { -1i64 } else { 0 };
                    for &byte in b {
                        v = (v << 8) | i64::from(byte);
                    }
                    (Value::Int(v), len)
                }
                7 => {
                    let b = rec.get(body..body + 8).context("record cut short")?;
                    (Value::Real(f64::from_be_bytes(b.try_into()?)), 8)
                }
                8 => (Value::Int(0), 0),
                9 => (Value::Int(1), 0),
                10 | 11 => bail!("reserved serial type {t}"),
                t => {
                    let len = ((t - 12) / 2) as usize;
                    let b = rec.get(body..body + len).context("record cut short")?.to_vec();
                    if t % 2 == 0 {
                        (Value::Blob(b), len)
                    } else {
                        (Value::Text(self.utf8(b)), len)
                    }
                }
            };
            body += len;
            values.push(value);
        }
        Ok(values)
    }

    fn utf8(&self, b: Vec<u8>) -> Vec<u8> {
        let Some(le) = self.utf16 else { return b };
        let units: Vec<u16> = (b.as_chunks::<2>().0.iter())
            .map(|&c| {
                if le {
                    u16::from_le_bytes(c)
                } else {
                    u16::from_be_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units).into_bytes()
    }
}

fn be16(b: &[u8], at: usize) -> anyhow::Result<u16> {
    Ok(u16::from_be_bytes(
        b.get(at..at + 2).context("past the page")?.try_into()?,
    ))
}

fn be32(b: &[u8], at: usize) -> anyhow::Result<u32> {
    Ok(u32::from_be_bytes(
        b.get(at..at + 4).context("past the page")?.try_into()?,
    ))
}

/// SQLite's varint at `at`: its value and length (1–9 bytes).
fn varint(b: &[u8], at: usize) -> anyhow::Result<(i64, usize)> {
    let mut v: u64 = 0;
    for i in 0..9 {
        let byte = *b.get(at + i).context("varint past the end")?;
        if i == 8 {
            return Ok((((v << 8) | u64::from(byte)) as i64, 9));
        }
        v = (v << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok((v as i64, i + 1));
        }
    }
    unreachable!()
}

/// What a write-ahead log holds as committed.
struct Wal {
    file: std::fs::File,
    page_size: usize,
    /// Where in the log each page's newest committed copy is.
    pages: HashMap<u32, u64>,
    /// The database's page count after the last commit.
    db_pages: Option<u32>,
}

/// The log at `path`: `None` when there is none (or it is empty, or its
/// header is not a log's — SQLite ignores such a log too).
fn read_wal(path: &Path) -> anyhow::Result<Option<Wal>> {
    let Ok(mut file) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let len = file.metadata()?.len();
    let mut header = [0u8; 32];
    if len < 32 || file.read_exact(&mut header).is_err() {
        return Ok(None);
    }
    let word = |b: &[u8], at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let magic = word(&header, 0);
    if magic & !1 != 0x377f_0682 {
        return Ok(None);
    }
    let big_endian = magic & 1 == 1;
    let page_size = match word(&header, 8) {
        1 => 65536,
        n => n as usize,
    };
    if !page_size.is_power_of_two() || !(512..=65536).contains(&page_size) {
        return Ok(None);
    }
    let (salt1, salt2) = (word(&header, 16), word(&header, 20));
    let mut sum = checksum((0, 0), &header[..24], big_endian);
    if sum != (word(&header, 24), word(&header, 28)) {
        return Ok(None);
    }
    let mut pending: Vec<(u32, u64)> = Vec::new();
    let mut committed: HashMap<u32, u64> = HashMap::new();
    let mut db_pages = None;
    // One frame at a time (its header and page), only checksummed here.
    let mut frame = vec![0u8; 24 + page_size];
    let mut reader = std::io::BufReader::with_capacity(1 << 16, &mut file);
    let mut at = 32u64;
    // Frames count while their salts are the header's and their checksums
    // run on unbroken; those after the last commit frame do not.
    while at + frame.len() as u64 <= len && reader.read_exact(&mut frame).is_ok() {
        let page = word(&frame, 0);
        let after_commit = word(&frame, 4);
        if (word(&frame, 8), word(&frame, 12)) != (salt1, salt2) {
            break;
        }
        sum = checksum(sum, &frame[..8], big_endian);
        sum = checksum(sum, &frame[24..], big_endian);
        if sum != (word(&frame, 16), word(&frame, 20)) {
            break;
        }
        pending.push((page, at + 24));
        if after_commit != 0 {
            committed.extend(pending.drain(..));
            db_pages = Some(after_commit);
        }
        at += frame.len() as u64;
    }
    Ok(Some(Wal {
        file,
        page_size,
        pages: committed,
        db_pages,
    }))
}

/// The log's running checksum, carried on over `data`.
fn checksum((mut s0, mut s1): (u32, u32), data: &[u8], big_endian: bool) -> (u32, u32) {
    let word = |b: [u8; 4]| {
        if big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    };
    for pair in data.as_chunks::<4>().0.as_chunks::<2>().0 {
        s0 = s0.wrapping_add(word(pair[0])).wrapping_add(s1);
        s1 = s1.wrapping_add(word(pair[1])).wrapping_add(s0);
    }
    (s0, s1)
}

// ── The schema: column names from `CREATE TABLE` ─────────────────────────────

/// SQL's tokens: words, quoted names (unquoted), strings (`'…'`, quotes
/// kept), numbers and single punctuation; comments dropped.
fn tokens(sql: &str) -> anyhow::Result<Vec<String>> {
    let c: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '-' && c.get(i + 1) == Some(&'-') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if let Some(close) = match ch {
            '"' => Some('"'),
            '`' => Some('`'),
            '[' => Some(']'),
            '\'' => Some('\''),
            _ => None,
        } {
            // (a doubled closing quote is one of it, inside)
            let mut s = String::new();
            i += 1;
            loop {
                ensure!(i < c.len(), "unclosed {ch}");
                if c[i] == close {
                    if close != ']' && c.get(i + 1) == Some(&close) {
                        s.push(close);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                s.push(c[i]);
                i += 1;
            }
            out.push(if ch == '\'' { format!("'{s}'") } else { s });
        } else if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$' || c[i] == '.') {
                i += 1;
            }
            out.push(c[start..i].iter().collect());
        } else {
            out.push(ch.to_string());
            i += 1;
        }
    }
    Ok(out)
}

/// The columns `CREATE TABLE` `sql` makes, in order.
fn columns_of(sql: &str) -> anyhow::Result<Vec<Column>> {
    let t = tokens(sql)?;
    let open = t.iter().position(|s| s == "(").context("no column list")?;
    // The column list's parts, split at its top-level commas.
    let mut parts: Vec<Vec<String>> = vec![vec![]];
    let mut depth = 0;
    let mut end = None;
    for (i, s) in t.iter().enumerate().skip(open + 1) {
        match s.as_str() {
            "(" => depth += 1,
            ")" if depth == 0 => {
                end = Some(i);
                break;
            }
            ")" => depth -= 1,
            "," if depth == 0 => {
                parts.push(vec![]);
                continue;
            }
            _ => {}
        }
        parts.last_mut().context("parts")?.push(s.clone());
    }
    let end = end.context("column list not closed")?;
    let after: Vec<String> = t[end + 1..].iter().map(|s| s.to_ascii_uppercase()).collect();
    ensure!(!after.iter().any(|s| s == "ROWID"), "WITHOUT ROWID");

    let is = |s: &String, k: &str| s.eq_ignore_ascii_case(k);
    let mut columns = Vec::new();
    // (each column's declared type, upper case)
    let mut types: Vec<String> = Vec::new();
    // A table-level `PRIMARY KEY (one)`: which column, when one.
    let mut table_key: Option<String> = None;
    for part in parts {
        let Some(first) = part.first() else { continue };
        if ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"]
            .iter()
            .any(|k| is(first, k))
        {
            // (only the one form that can make a rowid alias matters)
            let mut p = part.iter().skip_while(|s| !is(s, "PRIMARY"));
            if p.next().is_some() && p.next().is_some_and(|s| is(s, "KEY")) && p.next().is_some_and(|s| s == "(") {
                let inner: Vec<&String> = p.take_while(|s| *s != ")").collect();
                if let [name] | [name, _] = inner.as_slice() {
                    if inner.len() == 1 || is(inner[1], "ASC") {
                        table_key = Some((*name).clone());
                    }
                }
            }
            continue;
        }
        const ENDS_TYPE: [&str; 10] = [
            "CONSTRAINT",
            "PRIMARY",
            "NOT",
            "NULL",
            "UNIQUE",
            "CHECK",
            "DEFAULT",
            "COLLATE",
            "REFERENCES",
            "GENERATED",
        ];
        let rest = &part[1..];
        let type_end = (rest.iter())
            .position(|s| ENDS_TYPE.iter().any(|k| is(s, k)) || is(s, "AS"))
            .unwrap_or(rest.len());
        // (a type's own parenthesised size, `VARCHAR(20)`, is part of it)
        let type_name: Vec<&String> = rest[..type_end].iter().take_while(|s| *s != "(").collect();
        let type_name = type_name
            .iter()
            .map(|s| s.to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(" ");
        let cons = &rest[type_end..];
        // Whether each token is outside parentheses: the constraints' own
        // words, not those of an expression in one (`CHECK (CAST(x AS …))`).
        let mut depth = 0i32;
        let top: Vec<bool> = (cons.iter())
            .map(|s| {
                let outside = depth == 0;
                match s.as_str() {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    _ => {}
                }
                outside && s != "("
            })
            .collect();
        let at_top = |i: usize, k: &str| top[i] && is(&cons[i], k);
        ensure!(
            !(0..cons.len()).any(|i| at_top(i, "GENERATED") || at_top(i, "AS")),
            "generated column {first}"
        );
        let key_at = (0..cons.len().saturating_sub(1)).find(|&i| at_top(i, "PRIMARY") && at_top(i + 1, "KEY"));
        let desc = key_at.is_some_and(|k| cons.get(k + 2).is_some_and(|s| is(s, "DESC")));
        let default = ((0..cons.len()).find(|&i| at_top(i, "DEFAULT")))
            .map(|d| literal(&cons[d + 1..]))
            .unwrap_or(Value::Null);
        // (SQLite's affinity rules, in their order: INT first)
        let has = |ks: &[&str]| ks.iter().any(|k| type_name.contains(k));
        let real = !has(&["INT", "CHAR", "CLOB", "TEXT", "BLOB"]) && has(&["REAL", "FLOA", "DOUB"]);
        types.push(type_name.clone());
        columns.push(Column {
            name: first.clone(),
            rowid: type_name == "INTEGER" && key_at.is_some() && !desc,
            real,
            default,
        });
    }
    if let Some(key) = table_key {
        for (c, t) in columns.iter_mut().zip(&types) {
            if c.name.eq_ignore_ascii_case(&key) && t == "INTEGER" {
                c.rowid = true;
            }
        }
    }
    ensure!(!columns.is_empty(), "no columns");
    Ok(columns)
}

/// The value of a `DEFAULT` clause's literal (from its tokens on): a
/// number, string, NULL or TRUE/FALSE, parenthesised or not; anything else
/// (an expression, `CURRENT_TIME…`) as NULL.
fn literal(t: &[String]) -> Value {
    let (sign, t) = match t.first().map(String::as_str) {
        Some("(") => return literal(&t[1..]),
        Some("-") => (-1.0, &t[1..]),
        Some("+") => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    let Some(s) = t.first() else { return Value::Null };
    if let Some(text) = s.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Value::Text(text.as_bytes().to_vec());
    }
    match s.to_ascii_uppercase().as_str() {
        "NULL" => return Value::Null,
        "TRUE" => return Value::Int(1),
        "FALSE" => return Value::Int(0),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>() {
        return Value::Int(if sign < 0.0 { -i } else { i });
    }
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if let Ok(i) = i64::from_str_radix(h, 16) {
            return Value::Int(if sign < 0.0 { -i } else { i });
        }
    }
    s.parse::<f64>().map_or(Value::Null, |f| Value::Real(sign * f))
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: GPL-3.0-only
//! On-disk form of one database: a directory holding
//!
//! - `catalog.json` — table definitions, sequences, and which Parquet file
//!   holds each table as of checkpoint generation `G`;
//! - `t<i>.<G>.parquet` — one checkpointed table each (Snappy);
//! - `wal.<G>.log` — every change committed since that checkpoint.
//!
//! A WAL record is one committed statement or transaction:
//! `SKW1 | header_len u32 | body_len u64 | header (JSON) | body | crc32`,
//! the body holding the record's Arrow batches as IPC streams. Replay stops at
//! the first torn or corrupt record (a crash mid-write) and truncates there.
//!
//! A checkpoint writes generation `G+1` in full, switches `catalog.json` to it
//! with an atomic rename, then deletes generation `G`. A crash at any point
//! leaves either the old catalog with its WAL, or the new one with an empty
//! WAL — never a WAL replayed onto a checkpoint that already contains it.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use datafusion::arrow::compute::concat_batches;
use datafusion::arrow::ipc::reader::StreamReader;
use datafusion::arrow::ipc::writer::StreamWriter;
use datafusion::arrow::record_batch::RecordBatch;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use serde::{Deserialize, Serialize};

use super::catalog::{SeqDef, TableDef};
use crate::Error;

const MAGIC: &[u8; 4] = b"SKW1";

/// One logged change.
#[derive(Debug, Clone)]
pub enum Op {
    /// Create a table or replace its definition (indexes, ALTER).
    SetDef(TableDef),
    DropTable(String),
    Append {
        table: String,
        batch: RecordBatch,
    },
    /// Remove rows by position (ascending).
    Delete {
        table: String,
        rows: Vec<u32>,
    },
    /// Overwrite rows by position (ascending) with the rows of `batch`.
    Update {
        table: String,
        rows: Vec<u32>,
        batch: RecordBatch,
    },
    /// Replace a table's contents (ALTER TABLE).
    Replace {
        table: String,
        batch: RecordBatch,
    },
    SeqCreate {
        name: String,
        def: SeqDef,
    },
    SeqDrop(String),
}

#[derive(Serialize, Deserialize)]
enum OpHeader {
    SetDef(TableDef),
    DropTable(String),
    Append {
        table: String,
        batch: usize,
    },
    Delete {
        table: String,
        rows: Vec<u32>,
    },
    Update {
        table: String,
        rows: Vec<u32>,
        batch: usize,
    },
    Replace {
        table: String,
        batch: usize,
    },
    SeqCreate {
        name: String,
        def: SeqDef,
    },
    SeqDrop(String),
}

#[derive(Serialize, Deserialize)]
struct RecordHeader {
    ops: Vec<OpHeader>,
    /// Current values of the sequences drawn from since the last record.
    seqs: BTreeMap<String, SeqDef>,
}

/// A decoded WAL record.
pub struct Record {
    pub ops: Vec<Op>,
    pub seqs: BTreeMap<String, SeqDef>,
}

#[derive(Serialize, Deserialize, Default)]
struct CatalogFile {
    version: u32,
    generation: u64,
    tables: Vec<CatalogTable>,
    sequences: BTreeMap<String, SeqDef>,
}

#[derive(Serialize, Deserialize)]
struct CatalogTable {
    def: TableDef,
    /// File name within the directory; `None` for an empty table.
    file: Option<String>,
}

/// A table as loaded from disk.
pub struct LoadedTable {
    pub def: TableDef,
    pub batches: Vec<RecordBatch>,
}

pub struct Loaded {
    pub tables: Vec<LoadedTable>,
    pub sequences: BTreeMap<String, SeqDef>,
    pub generation: u64,
    pub wal: Vec<Record>,
    /// Bytes of valid WAL (where appending continues).
    pub wal_len: u64,
}

fn io(e: impl std::fmt::Display) -> Error {
    Error::Io(e.to_string())
}

fn catalog_path(dir: &Path) -> PathBuf {
    dir.join("catalog.json")
}

pub fn wal_path(dir: &Path, generation: u64) -> PathBuf {
    dir.join(format!("wal.{generation}.log"))
}

/// Read the checkpoint and the WAL after it. A missing directory is an empty
/// database.
pub fn load(dir: &Path) -> Result<Loaded, Error> {
    let cat: CatalogFile = match fs::read(catalog_path(dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| Error::Io(format!("catalog.json: {e}")))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => CatalogFile::default(),
        Err(e) => return Err(io(e)),
    };
    let mut tables = Vec::with_capacity(cat.tables.len());
    for t in cat.tables {
        let batches = match &t.file {
            Some(name) => read_parquet(&dir.join(name), &t.def)?,
            None => Vec::new(),
        };
        tables.push(LoadedTable { def: t.def, batches });
    }
    let wal_file = wal_path(dir, cat.generation);
    let (wal, wal_len) = read_wal(&wal_file)?;
    Ok(Loaded {
        tables,
        sequences: cat.sequences,
        generation: cat.generation,
        wal,
        wal_len,
    })
}

fn read_parquet(path: &Path, def: &TableDef) -> Result<Vec<RecordBatch>, Error> {
    let file = File::open(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)
        .and_then(|b| b.with_batch_size(64 * 1024).build())
        .map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
    let schema = def.schema();
    let mut out = Vec::new();
    for batch in reader {
        let batch = batch.map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        // Columns are positional; the def's schema is authoritative (names,
        // nullability), the file's types must match it.
        out.push(RecordBatch::try_new(schema.clone(), batch.columns().to_vec()).map_err(io)?);
    }
    Ok(out)
}

fn read_wal(path: &Path) -> Result<(Vec<Record>, u64), Error> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(io(e)),
    };
    let mut records = Vec::new();
    let mut at = 0usize;
    while let Some((record, len)) = decode_record(&bytes[at..]) {
        records.push(record);
        at += len;
    }
    if at < bytes.len() {
        eprintln!(
            "[skill-db] {}: dropping {} bytes of torn WAL tail",
            path.display(),
            bytes.len() - at
        );
    }
    Ok((records, at as u64))
}

fn decode_record(b: &[u8]) -> Option<(Record, usize)> {
    if b.len() < 16 || &b[..4] != MAGIC {
        return None;
    }
    let hlen = u32::from_le_bytes(b[4..8].try_into().ok()?) as usize;
    let blen = u64::from_le_bytes(b[8..16].try_into().ok()?) as usize;
    let end = 16usize.checked_add(hlen)?.checked_add(blen)?;
    if b.len() < end + 4 {
        return None;
    }
    let crc = u32::from_le_bytes(b[end..end + 4].try_into().ok()?);
    if crc32fast::hash(&b[16..end]) != crc {
        return None;
    }
    let header: RecordHeader = serde_json::from_slice(&b[16..16 + hlen]).ok()?;
    let mut batches = Vec::new();
    let mut body = &b[16 + hlen..end];
    while !body.is_empty() {
        let n = u64::from_le_bytes(body.get(..8)?.try_into().ok()?) as usize;
        let chunk = body.get(8..8 + n)?;
        let mut reader = StreamReader::try_new(chunk, None).ok()?;
        batches.push(reader.next()?.ok()?);
        body = &body[8 + n..];
    }
    let batch = |i: usize| batches.get(i).cloned();
    let mut ops = Vec::with_capacity(header.ops.len());
    for h in header.ops {
        ops.push(match h {
            OpHeader::SetDef(d) => Op::SetDef(d),
            OpHeader::DropTable(t) => Op::DropTable(t),
            OpHeader::Append { table, batch: i } => Op::Append {
                table,
                batch: batch(i)?,
            },
            OpHeader::Delete { table, rows } => Op::Delete { table, rows },
            OpHeader::Update { table, rows, batch: i } => Op::Update {
                table,
                rows,
                batch: batch(i)?,
            },
            OpHeader::Replace { table, batch: i } => Op::Replace {
                table,
                batch: batch(i)?,
            },
            OpHeader::SeqCreate { name, def } => Op::SeqCreate { name, def },
            OpHeader::SeqDrop(n) => Op::SeqDrop(n),
        });
    }
    Some((Record { ops, seqs: header.seqs }, end + 4))
}

fn encode_record(ops: &[Op], seqs: &BTreeMap<String, SeqDef>) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    let mut n_batches = 0usize;
    let mut push = |batch: &RecordBatch| -> Result<usize, Error> {
        let mut buf = Vec::new();
        {
            let mut w = StreamWriter::try_new(&mut buf, &batch.schema()).map_err(io)?;
            w.write(batch).map_err(io)?;
            w.finish().map_err(io)?;
        }
        body.extend_from_slice(&(buf.len() as u64).to_le_bytes());
        body.extend_from_slice(&buf);
        n_batches += 1;
        Ok(n_batches - 1)
    };
    let mut headers = Vec::with_capacity(ops.len());
    for op in ops {
        headers.push(match op {
            Op::SetDef(d) => OpHeader::SetDef(d.clone()),
            Op::DropTable(t) => OpHeader::DropTable(t.clone()),
            Op::Append { table, batch } => OpHeader::Append {
                table: table.clone(),
                batch: push(batch)?,
            },
            Op::Delete { table, rows } => OpHeader::Delete {
                table: table.clone(),
                rows: rows.clone(),
            },
            Op::Update { table, rows, batch } => OpHeader::Update {
                table: table.clone(),
                rows: rows.clone(),
                batch: push(batch)?,
            },
            Op::Replace { table, batch } => OpHeader::Replace {
                table: table.clone(),
                batch: push(batch)?,
            },
            Op::SeqCreate { name, def } => OpHeader::SeqCreate {
                name: name.clone(),
                def: *def,
            },
            Op::SeqDrop(n) => OpHeader::SeqDrop(n.clone()),
        });
    }
    let header = serde_json::to_vec(&RecordHeader {
        ops: headers,
        seqs: seqs.clone(),
    })
    .map_err(io)?;
    let mut out = Vec::with_capacity(20 + header.len() + body.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&body);
    let crc = crc32fast::hash(&out[16..]);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// The open WAL of a file-backed database.
pub struct Wal {
    dir: PathBuf,
    generation: u64,
    file: File,
    len: u64,
}

impl Wal {
    /// Open `wal.<generation>.log` for appending after `len` valid bytes
    /// (cutting off a torn tail).
    pub fn open(dir: &Path, generation: u64, len: u64) -> Result<Wal, Error> {
        let path = wal_path(dir, generation);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        if file.metadata().map_err(io)?.len() != len {
            file.set_len(len).map_err(io)?;
        }
        let mut wal = Wal {
            dir: dir.to_path_buf(),
            generation,
            file,
            len,
        };
        wal.seek_end()?;
        Ok(wal)
    }

    fn seek_end(&mut self) -> Result<(), Error> {
        use std::io::Seek;
        self.file.seek(std::io::SeekFrom::Start(self.len)).map_err(io)?;
        Ok(())
    }

    pub fn bytes(&self) -> u64 {
        self.len
    }

    /// Append one record and make it durable.
    pub fn append(&mut self, ops: &[Op], seqs: &BTreeMap<String, SeqDef>) -> Result<(), Error> {
        let bytes = encode_record(ops, seqs)?;
        if let Err(e) = self.file.write_all(&bytes).and_then(|()| sync(&self.file)) {
            // Leave no half record behind for the next append to follow.
            let _ = self.file.set_len(self.len);
            let _ = self.seek_end();
            return Err(io(e));
        }
        self.len += bytes.len() as u64;
        Ok(())
    }

    /// Write a new checkpoint generation from `tables` and switch to it.
    pub fn checkpoint(
        &mut self,
        tables: &[(&TableDef, Vec<RecordBatch>)],
        seqs: &BTreeMap<String, SeqDef>,
    ) -> Result<(), Error> {
        let next = self.generation + 1;
        let mut cat = CatalogFile {
            version: 1,
            generation: next,
            tables: Vec::with_capacity(tables.len()),
            sequences: seqs.clone(),
        };
        for (i, (def, batches)) in tables.iter().enumerate() {
            let rows: usize = batches.iter().map(RecordBatch::num_rows).sum();
            let file = if rows == 0 {
                None
            } else {
                let name = format!("t{i}.{next}.parquet");
                write_parquet(&self.dir.join(&name), def, batches)?;
                Some(name)
            };
            cat.tables.push(CatalogTable {
                def: (*def).clone(),
                file,
            });
        }
        // New (empty) WAL first, so the switched catalog always has one.
        let new_wal = wal_path(&self.dir, next);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&new_wal)
            .map_err(io)?;
        let tmp = self.dir.join("catalog.json.tmp");
        let bytes = serde_json::to_vec_pretty(&cat).map_err(io)?;
        {
            let mut f = File::create(&tmp).map_err(io)?;
            f.write_all(&bytes).map_err(io)?;
            sync(&f).map_err(io)?;
        }
        fs::rename(&tmp, catalog_path(&self.dir)).map_err(io)?;
        sync_dir(&self.dir);
        let old = self.generation;
        self.generation = next;
        self.file = file;
        self.len = 0;
        remove_generation(&self.dir, old);
        Ok(())
    }
}

fn write_parquet(path: &Path, def: &TableDef, batches: &[RecordBatch]) -> Result<(), Error> {
    let schema = def.schema();
    let batch = concat_batches(&schema, batches).map_err(io)?;
    let props = WriterProperties::builder().set_compression(Compression::SNAPPY).build();
    let file = File::create(path).map_err(io)?;
    let mut w = ArrowWriter::try_new(file, schema, Some(props)).map_err(io)?;
    w.write(&batch).map_err(io)?;
    let file = w.into_inner().map_err(io)?;
    sync(&file).map_err(io)
}

/// Delete the files of checkpoint `generation`.
fn remove_generation(dir: &Path, generation: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let suffix_parquet = format!(".{generation}.parquet");
    let wal = format!("wal.{generation}.log");
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(&suffix_parquet) || name == wal {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Remove files of generations older than `current` (left by a crash between
/// a catalog switch and the cleanup after it).
pub fn remove_stale(dir: &Path, current: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let generation = if let Some(rest) = name.strip_prefix("wal.").and_then(|r| r.strip_suffix(".log")) {
            rest.parse::<u64>().ok()
        } else if let Some(rest) = name.strip_suffix(".parquet") {
            rest.rsplit('.').next().and_then(|g| g.parse::<u64>().ok())
        } else {
            None
        };
        if generation.is_some_and(|g| g != current) || name == "catalog.json.tmp" {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// `fsync`. On macOS `File::sync_data` is `F_FULLFSYNC` (a full device cache
/// flush, ~10 ms); plain `fsync` is what DuckDB and SQLite use there.
fn sync(file: &File) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is owned by `file`, open for the call.
        if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        file.sync_data()
    }
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = sync(&d);
    }
    #[cfg(not(unix))]
    let _ = dir;
}

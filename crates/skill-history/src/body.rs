// SPDX-License-Identifier: GPL-3.0-only
//! What the body was doing in a recording: skin conductance, heart, skin
//! temperature and fNIRS, read back from a session's sidecars, summed up, and
//! searched for stretches above or below a value.
//!
//! fNIRS is recorded as raw light intensities and its wavelengths are not
//! known here, so no haemoglobin concentrations are claimed. What is given is
//! the change in optical density from the recording's start, and an
//! oxygenation index from it (infrared less red): relative, comparable within
//! a recording.

use rayon::prelude::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use skill_data::session_csv::{fnirs_csv_path, sensors_csv_path, vitals_csv_path};
use skill_data::session_paths::{fnirs_parquet_path, is_sidecar_file, sensors_parquet_path, vitals_parquet_path};

/// The signals offered, in the order they are shown: id and unit.
pub const SIGNALS: [(&str, &str); 10] = [
    ("eda_scl", "µS"),
    ("eda_scr_per_min", "1/min"),
    ("eda_scr_amplitude", "µS"),
    ("eda_arousal", "z"),
    ("eda", "µS"),
    ("heart_rate", "bpm"),
    ("spo2", "%"),
    ("temperature", "°C"),
    ("fnirs_oxy_left", "ΔOD"),
    ("fnirs_oxy_right", "ΔOD"),
];

/// A signal over time: `(unix seconds, value)`, in order, a second apart at
/// the closest.
pub type Points = Vec<(f64, f64)>;

/// The signals of one recording, by id.
pub type Signals = BTreeMap<&'static str, Points>;

/// How long the start of a recording is taken as fNIRS's baseline.
const BASELINE_S: f64 = 30.0;
/// The most points a series is given with.
const MOST_POINTS: usize = 400;
/// A stretch goes on over a break no longer than this in what was measured.
const GAP_S: f64 = 15.0;

struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.eq_ignore_ascii_case(name))
    }
}

/// The rows of a file; of the sensors' long one (a row per channel and
/// reading), only the channels offered.
fn read_csv(path: &Path) -> Option<Table> {
    let mut r = csv::ReaderBuilder::new().flexible(true).from_path(path).ok()?;
    let columns: Vec<String> = r.headers().ok()?.iter().map(str::to_string).collect();
    let channel = columns.iter().position(|c| c.eq_ignore_ascii_case("channel"));
    let mut rows = vec![];
    let mut rec = csv::StringRecord::new();
    loop {
        match r.read_record(&mut rec) {
            Ok(true) => {}
            Ok(false) => break,
            // (one line is unreadable; the file, if it can be read no more)
            Err(e) if e.is_io_error() => break,
            Err(_) => continue,
        }
        let offered = channel.is_none_or(|c| rec.get(c).is_some_and(|c| SIGNALS.iter().any(|(id, _)| *id == c)));
        if offered {
            rows.push(rec.iter().map(str::to_string).collect());
        }
    }
    Some(Table { columns, rows })
}

#[cfg(feature = "parquet")]
fn read_parquet(path: &Path) -> Option<Table> {
    use arrow_array::{Array, Float32Array, Float64Array, StringArray};
    let file = std::fs::File::open(path).ok()?;
    let reader = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(file)
        .ok()?
        .build()
        .ok()?;
    let (mut columns, mut rows) = (vec![], vec![]);
    for batch in reader.filter_map(Result::ok) {
        if columns.is_empty() {
            columns = batch.schema().fields().iter().map(|f| f.name().clone()).collect();
        }
        for i in 0..batch.num_rows() {
            rows.push(
                batch
                    .columns()
                    .iter()
                    .map(|c| {
                        let any = c.as_any();
                        if c.is_null(i) {
                            String::new()
                        } else if let Some(a) = any.downcast_ref::<Float64Array>() {
                            a.value(i).to_string()
                        } else if let Some(a) = any.downcast_ref::<Float32Array>() {
                            a.value(i).to_string()
                        } else if let Some(a) = any.downcast_ref::<StringArray>() {
                            a.value(i).to_string()
                        } else {
                            String::new()
                        }
                    })
                    .collect(),
            );
        }
    }
    Some(Table { columns, rows })
}

#[cfg(not(feature = "parquet"))]
fn read_parquet(_: &Path) -> Option<Table> {
    None
}

fn read(csv: &Path, parquet: &Path) -> Option<Table> {
    if csv.exists() {
        read_csv(csv)
    } else if parquet.exists() {
        read_parquet(parquet)
    } else {
        None
    }
}

fn number(row: &[String], at: usize) -> Option<f64> {
    row.get(at)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// When the recording at `path` began, as its name says (`exg_1700000000`).
fn started(path: &Path) -> f64 {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.split('_').nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0)
}

/// `points` in order, each second's as its mean.
fn per_second(mut points: Points) -> Points {
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Points = vec![];
    let (mut second, mut sum, mut n) = (f64::NEG_INFINITY, 0.0, 0u32);
    for (t, v) in points {
        if t.floor() != second {
            if n > 0 {
                out.push((second, sum / f64::from(n)));
            }
            (second, sum, n) = (t.floor(), 0.0, 0);
        }
        sum += v;
        n += 1;
    }
    if n > 0 {
        out.push((second, sum / f64::from(n)));
    }
    out
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

/// The change in optical density of a light's channel from its baseline, the
/// ambient light taken off where it was measured.
fn optical_density(light: &Points, ambient: Option<&Points>) -> Points {
    let dark: BTreeMap<i64, f64> = ambient.into_iter().flatten().map(|(t, v)| (*t as i64, *v)).collect();
    let lit: Points = light
        .iter()
        .map(|(t, v)| (*t, v - dark.get(&(*t as i64)).copied().unwrap_or(0.0)))
        .filter(|(_, v)| *v > 0.0)
        .collect();
    let Some(from) = lit.first().map(|p| p.0) else {
        return vec![];
    };
    let first = lit.iter().filter(|p| p.0 - from <= BASELINE_S).map(|p| p.1).collect();
    let Some(base) = median(first).filter(|b| *b > 0.0) else {
        return vec![];
    };
    lit.into_iter().map(|(t, v)| (t, -(v / base).ln())).collect()
}

/// A file as it was: its size and when it was written to.
type Stamp = Option<(u64, std::time::SystemTime)>;
/// What was read before, and of which files.
type Kept = Vec<(PathBuf, [Stamp; 6], Arc<Signals>)>;
/// The most recordings kept read.
const MOST_KEPT: usize = 16;

/// Every signal recorded with the recording at `eeg` (its EEG file's path);
/// read once while its files stay as they are.
pub fn signals(eeg: &Path) -> Arc<Signals> {
    static KEPT: Mutex<Kept> = Mutex::new(vec![]);
    let stamps = [
        sensors_csv_path(eeg),
        sensors_parquet_path(eeg),
        vitals_csv_path(eeg),
        vitals_parquet_path(eeg),
        fnirs_csv_path(eeg),
        fnirs_parquet_path(eeg),
    ]
    .map(|p| {
        std::fs::metadata(p)
            .ok()
            .and_then(|m| Some((m.len(), m.modified().ok()?)))
    });
    let kept = || KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, _, s)) = kept().iter().find(|(p, was, _)| p == eeg && *was == stamps) {
        return s.clone();
    }
    let read = Arc::new(read_signals(eeg));
    let mut kept = kept();
    kept.retain(|(p, ..)| p != eeg);
    if kept.len() >= MOST_KEPT {
        kept.remove(0);
    }
    kept.push((eeg.to_path_buf(), stamps, read.clone()));
    read
}

fn read_signals(eeg: &Path) -> Signals {
    let start = started(eeg);
    // (a device's own clock counts from the recording's start)
    let when = |t: f64| if t < 1e9 { start + t } else { t };
    let mut out: BTreeMap<&'static str, Points> = BTreeMap::new();

    if let Some(t) = read(&sensors_csv_path(eeg), &sensors_parquet_path(eeg)) {
        if let (Some(ts), Some(ch), Some(val)) = (t.column("timestamp_s"), t.column("channel"), t.column("value")) {
            for row in &t.rows {
                let known = row
                    .get(ch)
                    .and_then(|c| SIGNALS.iter().find(|(id, _)| id.starts_with("eda") && id == c));
                if let (Some((id, _)), Some(at), Some(v)) = (known, number(row, ts), number(row, val)) {
                    out.entry(id).or_default().push((when(at), v));
                }
            }
        }
    }
    if let Some(t) = read(&vitals_csv_path(eeg), &vitals_parquet_path(eeg)) {
        if let Some(ts) = t.column("timestamp_s") {
            for (id, name) in [
                ("heart_rate", "hr_bpm"),
                ("spo2", "spo2_pct"),
                ("temperature", "temperature_c"),
            ] {
                let Some(c) = t.column(name) else { continue };
                for row in &t.rows {
                    if let (Some(at), Some(v)) = (number(row, ts), number(row, c)) {
                        out.entry(id).or_default().push((when(at), v));
                    }
                }
            }
        }
    }
    if let Some(t) = read(&fnirs_csv_path(eeg), &fnirs_parquet_path(eeg)) {
        if let Some(ts) = t.column("timestamp_s") {
            let channel = |name: &str| -> Option<Points> {
                let c = t.column(name)?;
                let points = t
                    .rows
                    .iter()
                    .filter_map(|r| Some((when(number(r, ts)?), number(r, c)?)))
                    .collect();
                Some(per_second(points))
            };
            for (id, side) in [("fnirs_oxy_left", "Left"), ("fnirs_oxy_right", "Right")] {
                let (Some(ir), Some(red)) = (channel(&format!("IR {side}")), channel(&format!("Red {side}"))) else {
                    continue;
                };
                let ambient = channel(&format!("Ambient {side}"));
                let red: BTreeMap<i64, f64> = optical_density(&red, ambient.as_ref())
                    .into_iter()
                    .map(|(t, v)| (t as i64, v))
                    .collect();
                let oxy: Points = optical_density(&ir, ambient.as_ref())
                    .into_iter()
                    .filter_map(|(t, v)| Some((t, v - red.get(&(t as i64))?)))
                    .collect();
                if !oxy.is_empty() {
                    out.insert(id, oxy);
                }
            }
        }
    }
    out.into_iter().map(|(id, p)| (id, per_second(p))).collect()
}

/// A signal over a stretch of time, summed up.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub id: &'static str,
    pub unit: &'static str,
    pub n: usize,
    pub mean: f64,
    pub min: f64,
    pub max: f64,
    pub points: Points,
}

/// `points` thinned to [`MOST_POINTS`], each the mean of those it stands for.
fn thinned(points: &[(f64, f64)]) -> Points {
    let step = points.len().div_ceil(MOST_POINTS).max(1);
    points
        .chunks(step)
        .map(|c| (c[0].0, c.iter().map(|p| p.1).sum::<f64>() / c.len() as f64))
        .collect()
}

/// The recordings' EEG files that may reach into a stretch of time.
fn recordings(skill_dir: &Path, start: u64, end: u64) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = crate::cache::dirs_for_range(skill_dir, start, end)
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        // Begun before the end and written to since the start: the others are
        // not read through for nothing.
        .filter(|p| {
            let written = std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            started(p) <= end as f64 && written.is_none_or(|w| w.as_secs() >= start)
        })
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let recording = name.ends_with(".csv") || name.ends_with(".parquet");
            name.starts_with("exg_") && recording && !is_sidecar_file(name)
        })
        .collect();
    // One recording's two formats are one recording.
    out.sort();
    out.dedup_by_key(|p| p.with_extension(""));
    out
}

/// The signals measured between `start` and `end` (unix seconds).
pub fn metrics(skill_dir: &Path, start: u64, end: u64) -> Vec<Summary> {
    let mut all: Signals = BTreeMap::new();
    let read: Vec<_> = recordings(skill_dir, start, end)
        .par_iter()
        .map(|r| signals(r))
        .collect();
    for rec in read {
        for (id, points) in Signals::clone(&rec) {
            let within = points.into_iter().filter(|p| p.0 >= start as f64 && p.0 <= end as f64);
            all.entry(id).or_default().extend(within);
        }
    }
    SIGNALS
        .iter()
        .filter_map(|(id, unit)| {
            let points = per_second(all.remove(id)?);
            let n = points.len();
            if n == 0 {
                return None;
            }
            let values = || points.iter().map(|p| p.1);
            Some(Summary {
                id,
                unit,
                n,
                mean: values().sum::<f64>() / n as f64,
                min: values().fold(f64::INFINITY, f64::min),
                max: values().fold(f64::NEG_INFINITY, f64::max),
                points: thinned(&points),
            })
        })
        .collect()
}

/// A stretch in which a signal was above, or below, a value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stretch {
    pub start: f64,
    pub end: f64,
    pub mean: f64,
    /// The furthest it went past the value.
    pub peak: f64,
    pub csv_path: String,
}

fn stretches(points: &[(f64, f64)], above: bool, value: f64, least_s: f64, csv_path: &str) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = vec![];
    let mut run: Vec<(f64, f64)> = vec![];
    let mut close = |run: &mut Vec<(f64, f64)>| {
        if let (Some(first), Some(last)) = (run.first(), run.last()) {
            if last.0 - first.0 >= least_s {
                let values = || run.iter().map(|p| p.1);
                out.push(Stretch {
                    start: first.0,
                    end: last.0,
                    mean: values().sum::<f64>() / run.len() as f64,
                    peak: if above {
                        values().fold(f64::NEG_INFINITY, f64::max)
                    } else {
                        values().fold(f64::INFINITY, f64::min)
                    },
                    csv_path: csv_path.to_string(),
                });
            }
        }
        run.clear();
    };
    for &(t, v) in points {
        let past = if above { v >= value } else { v <= value };
        if !past || run.last().is_some_and(|l| t - l.0 > GAP_S) {
            close(&mut run);
        }
        if past {
            run.push((t, v));
        }
    }
    close(&mut run);
    out
}

/// What a search asks for.
#[derive(Debug, Clone)]
pub struct Query {
    pub start: u64,
    pub end: u64,
    pub signal: String,
    pub above: bool,
    pub value: f64,
    /// The shortest stretch to list, in seconds.
    pub least_s: f64,
    pub limit: usize,
}

/// The stretches a signal was past a value, the furthest past first.
pub fn search(skill_dir: &Path, q: &Query) -> Vec<Stretch> {
    let found: Vec<Vec<Stretch>> = recordings(skill_dir, q.start, q.end)
        .par_iter()
        .filter_map(|rec| {
            let s = signals(rec);
            let mut points = s.get(q.signal.as_str())?.clone();
            points.retain(|p| p.0 >= q.start as f64 && p.0 <= q.end as f64);
            Some(stretches(&points, q.above, q.value, q.least_s, &rec.to_string_lossy()))
        })
        .collect();
    let mut out: Vec<Stretch> = found.into_iter().flatten().collect();
    out.sort_by(|a, b| {
        let by_peak = a.peak.total_cmp(&b.peak);
        if q.above {
            by_peak.reverse()
        } else {
            by_peak
        }
    });
    out.truncate(q.limit);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const T0: u64 = 1_700_000_000;

    fn recording(dir: &Path) -> PathBuf {
        let day = dir.join("20231114");
        std::fs::create_dir_all(&day).unwrap();
        let eeg = day.join(format!("exg_{T0}.csv"));
        std::fs::write(&eeg, "timestamp_s\n").unwrap();
        eeg
    }

    #[test]
    fn eda_and_vitals_are_read_back_and_summed_up() {
        let dir = tempfile::tempdir().unwrap();
        let eeg = recording(dir.path());
        let mut s = String::from("timestamp_s,channel,unit,value\n");
        for i in 0..60 {
            s += &format!("{},eda_scl,µS,{}\n", T0 + i, if i < 30 { 2.0 } else { 6.0 });
            s += &format!("{},humidity,%,50\n", T0 + i);
        }
        std::fs::write(sensors_csv_path(&eeg), s).unwrap();
        std::fs::write(
            vitals_csv_path(&eeg),
            format!(
                "timestamp_s,hr_bpm,ibi_ms,spo2_pct,temperature_c\n{T0},60,,,\n{},80,,97,\n",
                T0 + 10
            ),
        )
        .unwrap();
        let m = metrics(dir.path(), T0, T0 + 100);
        let ids: Vec<&str> = m.iter().map(|s| s.id).collect();
        assert_eq!(ids, ["eda_scl", "heart_rate", "spo2"], "only what was measured");
        assert!((m[0].mean - 4.0).abs() < 1e-9 && m[0].max == 6.0 && m[0].n == 60);
        assert_eq!((m[1].mean, m[2].mean), (70.0, 97.0));

        let mut q = Query {
            start: T0,
            end: T0 + 100,
            signal: "eda_scl".into(),
            above: true,
            value: 5.0,
            least_s: 10.0,
            limit: 10,
        };
        let found = search(dir.path(), &q);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].start, found[0].end, found[0].peak),
            ((T0 + 30) as f64, (T0 + 59) as f64, 6.0)
        );
        q.least_s = 60.0;
        assert!(search(dir.path(), &q).is_empty(), "too short");
        q.above = false;
        q.least_s = 10.0;
        assert_eq!(search(dir.path(), &q)[0].end, (T0 + 29) as f64, "below");
        q.signal = "nothing".into();
        assert!(search(dir.path(), &q).is_empty());
    }

    /// Less infrared coming back than at the start (more oxygenated blood
    /// takes it up) raises the index; the same change in both lights is not
    /// oxygenation.
    #[test]
    fn fnirs_is_the_change_from_the_start_infrared_less_red() {
        let dir = tempfile::tempdir().unwrap();
        let eeg = recording(dir.path());
        let mut s = String::from("timestamp_s,IR Left,Red Left,Ambient Left,IR Right,Red Right\n");
        for i in 0..120 {
            let late = i >= 60;
            let (ir, both) = if late { (900.0, 500.0) } else { (1000.0, 1000.0) };
            // (the device counts from its start; ambient light on the left)
            s += &format!("{i},{},{},100,{both},{both}\n", ir + 100.0, 1100.0);
        }
        std::fs::write(fnirs_csv_path(&eeg), s).unwrap();
        let sig = signals(&eeg);
        let left = &sig["fnirs_oxy_left"];
        assert_eq!(left[0].0, T0 as f64, "in wall time");
        assert!(left[0].1.abs() < 1e-9 && (left[100].1 - (1000.0_f64 / 900.0).ln()).abs() < 1e-9);
        assert!(sig["fnirs_oxy_right"].iter().all(|p| p.1.abs() < 1e-9));
    }

    #[test]
    fn a_break_in_what_was_measured_ends_a_stretch() {
        let points: Points = [0.0, 1.0, 2.0, 60.0, 61.0].map(|t| (t, 9.0)).to_vec();
        let s = stretches(&points, true, 5.0, 0.0, "x");
        assert_eq!(
            s.iter().map(|s| (s.start, s.end)).collect::<Vec<_>>(),
            [(0.0, 2.0), (60.0, 61.0)]
        );
    }
}

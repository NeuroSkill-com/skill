// SPDX-License-Identifier: GPL-3.0-only
//! Recordings as EDF files (European Data Format, 16-bit, one-second data
//! records): what EEGLAB, MNE, EDFbrowser and most clinical viewers open.
//! One file per recording, its channels as recorded (µV), each scaled to
//! its own range; gaps in the recording are closed up, as EDF (not EDF+D)
//! is continuous.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::source::{self, Recording};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdfOptions {
    /// The recordings, by path (`.csv` or `.parquet`).
    pub recordings: Vec<String>,
    /// Where the files go (default: `exports/edf/<time>` under the data folder).
    pub out_dir: Option<PathBuf>,
    /// The local time's offset from UTC, for the start written in each file.
    #[serde(default)]
    pub tz_offset_secs: i64,
    /// Set (from anywhere) to stop; the files written are removed.
    #[serde(skip)]
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The user's labels: those in a recording go into its file as EDF+
    /// annotations (filled in by the daemon, from the label store).
    #[serde(skip)]
    pub labels: Vec<crate::LabelEvent>,
}

/// A note in an EDF+ file: when (seconds from its start), for how long, what.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub onset: f64,
    pub duration: f64,
    pub text: String,
}

/// The labels that fall in `rec`, as notes from its start (their words
/// without EDF+'s separators).
fn notes_in(rec: &Recording, labels: &[crate::LabelEvent]) -> Vec<Note> {
    let end = rec.end_utc.unwrap_or(f64::INFINITY);
    labels
        .iter()
        .filter(|l| l.end_utc > rec.start_utc && l.start_utc < end)
        .map(|l| {
            let mut text: String = l
                .text
                .chars()
                .filter(|c| !matches!(c, '\x00' | '\x14' | '\x15'))
                .collect();
            if !l.context.trim().is_empty() {
                text = format!("{text}: {}", l.context.trim());
                text.retain(|c| !matches!(c, '\x00' | '\x14' | '\x15'));
            }
            Note {
                onset: (l.start_utc - rec.start_utc).max(0.0),
                duration: (l.end_utc - l.start_utc).max(0.0),
                text,
            }
        })
        .collect()
}

/// Each record's annotation bytes (EDF+ TALs): its own start, then the notes
/// that begin in that second.
fn tals(notes: &[Note], records: usize) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = (0..records).map(|r| format!("+{r}\x14\x14\x00").into_bytes()).collect();
    for n in notes {
        let r = (n.onset.floor() as usize).min(records.saturating_sub(1));
        let when = if n.duration > 0.0 {
            format!("+{:.3}\x15{:.3}", n.onset, n.duration)
        } else {
            format!("+{:.3}", n.onset)
        };
        out[r].extend(format!("{when}\x14{}\x14\x00", n.text).into_bytes());
    }
    out
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EdfSummary {
    pub out_dir: PathBuf,
    pub files: Vec<PathBuf>,
    /// Those that could not be written, and why.
    pub skipped: Vec<(String, String)>,
}

/// Each recording of `opts` written as an EDF file.
pub fn export_edf(
    skill_dir: &Path,
    opts: &EdfOptions,
    progress: &mut dyn FnMut(crate::ExportProgress),
) -> Result<EdfSummary> {
    let out_dir = opts.out_dir.clone().unwrap_or_else(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        // "2026-11-27T10:04:05" → "20261127-100405"
        let at = crate::iso8601_utc(now + opts.tz_offset_secs as f64);
        let name = format!("{}-{}", at[..10].replace('-', ""), at[11..19].replace(':', ""));
        skill_dir.join("exports").join("edf").join(name)
    });
    std::fs::create_dir_all(&out_dir).with_context(|| format!("create {}", out_dir.display()))?;
    let recordings = source::discover(skill_dir, None, None, &opts.recordings);
    if recordings.is_empty() {
        bail!("none of those recordings were found");
    }
    let mut summary = EdfSummary {
        out_dir: out_dir.clone(),
        files: vec![],
        skipped: vec![],
    };
    let total = recordings.len();
    for (i, rec) in recordings.iter().enumerate() {
        let stem = rec.eeg_path.file_stem().and_then(|s| s.to_str()).unwrap_or("recording");
        let path = out_dir.join(format!("{stem}.edf"));
        let current = Some(rec.eeg_path.display().to_string());
        let mut sent = std::time::Instant::now();
        let mut at = |within: f64| -> Result<()> {
            if crate::cancelled(&opts.cancel) {
                bail!(crate::CANCELLED);
            }
            if sent.elapsed() >= std::time::Duration::from_millis(250) {
                sent = std::time::Instant::now();
                progress(crate::ExportProgress {
                    done: i,
                    total,
                    current: current.clone(),
                    fraction: (i as f64 + within) / total as f64,
                });
            }
            Ok(())
        };
        let notes = notes_in(rec, &opts.labels);
        let written = write_recording_with(rec, &path, opts.tz_offset_secs, &notes, &mut at);
        if crate::cancelled(&opts.cancel) {
            let _ = std::fs::remove_file(&path);
            for f in &summary.files {
                let _ = std::fs::remove_file(f);
            }
            let _ = std::fs::remove_dir(&out_dir);
            bail!(crate::CANCELLED);
        }
        match written {
            Ok(()) => summary.files.push(path),
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                summary
                    .skipped
                    .push((rec.eeg_path.display().to_string(), format!("{e:#}")));
            }
        }
    }
    progress(crate::ExportProgress {
        done: total,
        total,
        current: None,
        fraction: 1.0,
    });
    Ok(summary)
}

/// `value` in `width` characters, padded with spaces (EDF's header fields).
fn field(value: &str, width: usize) -> Vec<u8> {
    let mut b: Vec<u8> = value
        .chars()
        .filter(char::is_ascii)
        .take(width)
        .map(|c| c as u8)
        .collect();
    b.resize(width, b' ');
    b
}

/// A number in at most 8 characters, as precise as fits.
fn number(v: f64) -> String {
    for decimals in (0..=3).rev() {
        let s = format!("{v:.decimals$}");
        if s.len() <= 8 {
            return s;
        }
    }
    format!("{:.0}", v.clamp(-9_999_999.0, 99_999_999.0))
}

/// One recording into `path`: a first pass finds each channel's range and
/// the length, the second writes the records, so it is never held whole.
pub fn write_recording(rec: &Recording, path: &Path, tz_offset_secs: i64) -> Result<()> {
    write_recording_with(rec, path, tz_offset_secs, &[], &mut |_| Ok(()))
}

/// [`write_recording`], `how_far` told how far (0–1) as it writes, and stopping
/// when it says to.
fn write_recording_with(
    rec: &Recording,
    path: &Path,
    tz_offset_secs: i64,
    notes: &[Note],
    how_far: &mut dyn FnMut(f64) -> Result<()>,
) -> Result<()> {
    let n = rec.channel_names.len();
    if n == 0 {
        bail!("no channels");
    }
    // (EDF wants a whole number of samples a record: one second, rounded)
    let per_record = rec.sample_rate.round().max(1.0) as usize;
    let (mut lo, mut hi) = (vec![f32::MAX; n], vec![f32::MIN; n]);
    let mut frames = 0usize;
    source::read_eeg(rec, None, None, |_, frame| {
        if frames % 4096 == 0 {
            how_far(0.0)?;
        }
        for (k, v) in frame.iter().enumerate() {
            if v.is_finite() {
                lo[k] = lo[k].min(*v);
                hi[k] = hi[k].max(*v);
            }
        }
        frames += 1;
        Ok(())
    })?;
    if frames == 0 {
        bail!("no samples");
    }
    let records = frames.div_ceil(per_record);
    // Each channel's physical range, a little wider (and never empty).
    let ranges: Vec<(f64, f64)> = (lo.iter().zip(&hi))
        .map(|(&l, &h)| {
            let (l, h) = if l > h {
                (-1.0, 1.0)
            } else {
                (f64::from(l), f64::from(h))
            };
            let pad = ((h - l) * 0.01).max(1.0);
            let (l, h) = (l - pad, h + pad);
            // (as written: the header's text is what readers scale by)
            (number(l).parse().unwrap_or(l), number(h).parse().unwrap_or(h))
        })
        .collect();

    // "2026-10-26T09:59:30": the local start, as EDF's fields want it.
    let at = crate::iso8601_utc(rec.start_utc.floor() + tz_offset_secs as f64);
    let (y, mo, d, time) = (&at[0..4], &at[5..7], &at[8..10], &at[11..19]);
    const MONTHS: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let month = MONTHS[mo.parse::<usize>().unwrap_or(1).clamp(1, 12) - 1];
    // With notes, EDF+ (continuous): one more signal, the annotations, each
    // record's as long as the longest needs (even: they are 16-bit samples).
    let tal = (!notes.is_empty()).then(|| tals(notes, records));
    let tal_bytes = tal.as_ref().map_or(0, |t| {
        t.iter().map(Vec::len).max().unwrap_or(0).max(64).next_multiple_of(2)
    });
    let signals = n + usize::from(tal.is_some());
    let mut head = Vec::with_capacity(256 * (signals + 1));
    head.extend(field("0", 8));
    head.extend(field("X X X X", 80));
    let device = rec.device_name.as_deref().unwrap_or("X").replace(' ', "_");
    head.extend(field(&format!("Startdate {d}-{month}-{y} X X {device}"), 80));
    head.extend(field(&format!("{d}.{mo}.{}", &y[2..]), 8));
    head.extend(field(&time.replace(':', "."), 8));
    head.extend(field(&(256 * (signals + 1)).to_string(), 8));
    head.extend(field(if tal.is_some() { "EDF+C" } else { "" }, 44));
    head.extend(field(&records.to_string(), 8));
    head.extend(field("1", 8));
    head.extend(field(&signals.to_string(), 4));
    // Each field for every channel, then the annotations' (`k == n`).
    let each = |head: &mut Vec<u8>, width: usize, value: &dyn Fn(usize) -> String| {
        for k in 0..signals {
            head.extend(field(&value(k), width));
        }
    };
    let eeg = |k: usize| k < n;
    each(&mut head, 16, &|k| {
        if eeg(k) {
            format!("EEG {}", rec.channel_names[k])
        } else {
            "EDF Annotations".into()
        }
    });
    each(&mut head, 80, &|k| {
        if eeg(k) {
            "AgAgCl electrode".into()
        } else {
            String::new()
        }
    });
    each(&mut head, 8, &|k| if eeg(k) { "uV".into() } else { String::new() });
    each(&mut head, 8, &|k| {
        if eeg(k) {
            number(ranges[k].0)
        } else {
            "-1".into()
        }
    });
    each(&mut head, 8, &|k| if eeg(k) { number(ranges[k].1) } else { "1".into() });
    each(&mut head, 8, &|_| "-32768".into());
    each(&mut head, 8, &|_| "32767".into());
    each(&mut head, 80, &|_| String::new());
    each(&mut head, 8, &|k| {
        if eeg(k) {
            per_record.to_string()
        } else {
            (tal_bytes / 2).to_string()
        }
    });
    each(&mut head, 32, &|_| String::new());

    let file = std::fs::File::create(path).with_context(|| format!("create {}", path.display()))?;
    let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
    out.write_all(&head)?;
    // A record is each channel's second in turn: gathered, then written.
    let mut record = vec![vec![0i16; per_record]; n];
    let mut at = 0usize;
    let digital = |k: usize, v: f32| -> i16 {
        let (l, h) = ranges[k];
        let x = if v.is_finite() { f64::from(v) } else { (l + h) / 2.0 };
        (-32768.0 + (x - l) / (h - l) * 65535.0)
            .round()
            .clamp(-32768.0, 32767.0) as i16
    };
    let mut index = 0usize;
    let mut flush = |record: &mut Vec<Vec<i16>>, out: &mut std::io::BufWriter<std::fs::File>| -> Result<()> {
        for ch in record.iter_mut() {
            for v in ch.iter() {
                out.write_all(&v.to_le_bytes())?;
            }
            ch.iter_mut().for_each(|v| *v = 0);
        }
        // (the record's annotations, the rest of their space zeros)
        if let Some(t) = &tal {
            let mut bytes = t.get(index).cloned().unwrap_or_default();
            bytes.resize(tal_bytes, 0);
            out.write_all(&bytes)?;
        }
        index += 1;
        Ok(())
    };
    let mut written = 0usize;
    source::read_eeg(rec, None, None, |_, frame| {
        written += 1;
        if written % 1024 == 0 {
            how_far(written as f64 / frames as f64)?;
        }
        for (k, v) in frame.iter().enumerate().take(n) {
            record[k][at] = digital(k, *v);
        }
        at += 1;
        if at == per_record {
            flush(&mut record, &mut out)?;
            at = 0;
        }
        Ok(())
    })?;
    if at > 0 {
        // (the last second, the rest of it at mid-range)
        for (k, ch) in record.iter_mut().enumerate() {
            let mid = digital(k, ((ranges[k].0 + ranges[k].1) / 2.0) as f32);
            ch[at..].iter_mut().for_each(|v| *v = mid);
        }
        flush(&mut record, &mut out)?;
    }
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_written_and_read_back() {
        let dir = std::env::temp_dir().join(format!("skill-edf-{}", std::process::id()));
        let day = dir.join("20261026");
        std::fs::create_dir_all(&day).unwrap();
        let csv = day.join("exg_1793008770.csv");
        let mut text = String::from("timestamp,TP9,AF7\n");
        let rate = 256.0;
        for k in 0..(256 * 3 + 100) {
            let t = 1_793_008_770.0 + k as f64 / rate;
            let a = 30.0 * (std::f64::consts::TAU * 10.0 * k as f64 / rate).sin();
            text += &format!("{t:.6},{a:.3},{:.3}\n", -a / 2.0 + 5.0);
        }
        std::fs::write(&csv, text).unwrap();
        let s = export_edf(
            &dir,
            &EdfOptions {
                recordings: vec![csv.display().to_string()],
                out_dir: Some(dir.join("out")),
                tz_offset_secs: 0,
                cancel: None,
                labels: vec![crate::LabelEvent {
                    start_utc: 1_793_008_771.5,
                    end_utc: 1_793_008_773.0,
                    text: "eyes closed".into(),
                    context: String::new(),
                }],
            },
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(s.files.len(), 1, "{:?}", s.skipped);
        let data = bids_eeg::data::read_edf(&s.files[0], &Default::default()).unwrap();
        // (the label, as an EDF+ annotation where it was)
        let note = data
            .annotations
            .iter()
            .find(|a| a.description == "eyes closed")
            .expect("the label");
        assert!(
            (note.onset - 1.5).abs() < 0.01 && (note.duration - 1.5).abs() < 0.01,
            "{note:?}"
        );
        assert_eq!(data.channel_labels.len(), 2, "{:?}", data.channel_labels);
        assert_eq!(data.data[0].len(), 256 * 4, "four records, the last padded");
        // The 10 Hz wave at its amplitude, to within 16-bit steps.
        let peak = data.data[0][..256 * 3].iter().copied().fold(f64::MIN, f64::max);
        assert!((peak - 30.0).abs() < 0.5, "{peak}");
        let mean: f64 = data.data[1][..256 * 3].iter().sum::<f64>() / (256.0 * 3.0);
        assert!((mean - 5.0).abs() < 0.5, "{mean}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! Housekeeping: clean, stop, health, icons.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Result};
use chrono::{Local, TimeZone};
use serde_json::Value;

use crate::util::{self, dir_size, fmt_bytes, BOLD, CYAN, DIM, GREEN, RED, RESET, YELLOW};

fn remove_dir(p: &Path) -> Result<()> {
    for attempt in 0..3 {
        match fs::remove_dir_all(p) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 2 => std::thread::sleep(std::time::Duration::from_millis(500)),
            Err(e) => bail!("removing {}: {e}", p.display()),
        }
    }
    Ok(())
}

/// `clean deps`: gitignored JS / Xcode build output in the submodules.
pub fn clean_deps(_: Vec<String>) -> Result<()> {
    const DIRS: &[&str] = &[
        "node_modules",
        "neuroloop/node_modules",
        "neuroskill/node_modules",
        "extensions/browser/node_modules",
        "extensions/vscode/node_modules",
        // VS Code test runner binary (~640 MB)
        "extensions/vscode/.vscode-test",
        "extensions/widgets/.build",
        "build",
    ];
    let mut total = 0;
    for rel in DIRS {
        let p = util::root().join(rel);
        if !p.exists() {
            continue;
        }
        let bytes = dir_size(&p);
        total += bytes;
        print!("  removing {rel} ({})…", fmt_bytes(bytes));
        remove_dir(&p)?;
        println!(" done");
    }
    if total == 0 {
        println!("nothing to clean");
    } else {
        println!("\ncleaned {}", fmt_bytes(total));
    }
    Ok(())
}

/// `clean rust`: the whole target/.
pub fn clean_rust(_: Vec<String>) -> Result<()> {
    let p = util::root().join("target");
    if p.exists() {
        let bytes = dir_size(&p);
        remove_dir(&p)?;
        println!("removed target ({})", fmt_bytes(bytes));
    }
    Ok(())
}

/// `clean rust-debug [--dry-run] [--rebuild]`: drop target/debug and
/// target/tmp (stale profile/feature generations cargo never prunes; a clippy
/// run beside a test build roughly doubles it), optionally refill the cache.
pub fn slim_target(args: Vec<String>) -> Result<()> {
    let dry = args.iter().any(|a| a == "--dry-run");
    let rebuild = args.iter().any(|a| a == "--rebuild");
    if let Some(a) = args.iter().find(|a| *a != "--dry-run" && *a != "--rebuild") {
        eprintln!("Unknown flag: {a}\nUsage: scripts/cli.sh clean rust-debug [--dry-run] [--rebuild]");
        return Err(util::exit(1));
    }
    let gb = |b: u64| {
        let f = b as f64;
        if f >= 1024f64.powi(3) {
            format!("{:.1} GB", f / 1024f64.powi(3))
        } else {
            format!("{:.0} MB", f / 1024f64.powi(2))
        }
    };
    let target = util::root().join("target");
    let present: Vec<PathBuf> = ["debug", "tmp"]
        .iter()
        .map(|n| target.join(n))
        .filter(|p| p.exists())
        .collect();
    let before: u64 = present.iter().map(|p| dir_size(p)).sum();
    if present.is_empty() {
        println!("[slim-target] nothing to remove: no debug or tmp directory under target.");
    } else {
        for p in &present {
            println!(
                "[slim-target] {} {} ({})",
                if dry { "would remove" } else { "removing" },
                p.display(),
                gb(dir_size(p))
            );
        }
        if !dry {
            for p in &present {
                remove_dir(p)?;
            }
        }
    }
    if dry {
        println!("[slim-target] dry run: {} would be reclaimed.", gb(before));
        return Ok(());
    }
    println!("[slim-target] reclaimed {}.", gb(before));
    if rebuild {
        println!("[slim-target] rebuilding the test targets: cargo test --workspace --no-run");
        util::run(&["cargo", "test", "--workspace", "--no-run"])?;
        println!(
            "[slim-target] target/debug is now {}.",
            gb(dir_size(&target.join("debug")))
        );
    }
    Ok(())
}

/// `stop`: every running skill-daemon, by exact process name (`pkill -f`
/// also hit commands such as `tail -f skill-daemon.log`).
pub fn stop(_: Vec<String>) -> Result<()> {
    let (tool, status) = if cfg!(windows) {
        (
            "taskkill",
            Command::new("taskkill")
                .args(["/F", "/IM", "skill-daemon.exe"])
                .output(),
        )
    } else {
        ("pkill", Command::new("pkill").args(["-x", "skill-daemon"]).output())
    };
    match status {
        Err(e) => {
            eprintln!("could not run {tool}: {e}");
            Err(util::exit(1))
        }
        Ok(o) => {
            println!(
                "{}",
                if o.status.success() {
                    "skill-daemon stopped"
                } else {
                    "no skill-daemon running"
                }
            );
            Ok(())
        }
    }
}

// ── health ───────────────────────────────────────────────────────────────────

fn fmt_b(b: u64) -> String {
    let f = b as f64;
    if f >= 1e9 {
        format!("{:.2} GB", f / 1e9)
    } else if f >= 1e6 {
        format!("{:.1} MB", f / 1e6)
    } else if f >= 1e3 {
        format!("{:.1} KB", f / 1e3)
    } else {
        format!("{b} B")
    }
}

fn fmt_dur(s: i64) -> String {
    if s >= 3600 {
        format!("{}h {}m {}s", s / 3600, (s % 3600) / 60, s % 60)
    } else if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

fn local(utc: i64) -> chrono::DateTime<Local> {
    Local.timestamp_opt(utc, 0).single().unwrap_or_else(Local::now)
}

fn fmt_ts(utc: i64) -> String {
    local(utc).format("%b %-d, %H:%M:%S").to_string()
}

fn fmt_day(utc: i64) -> String {
    local(utc).format("%Y-%m-%d").to_string()
}

fn section(t: &str) {
    println!(
        "\n{BOLD}── {t} {}{RESET}",
        "─".repeat(62usize.saturating_sub(t.chars().count()))
    );
}

fn row(l: &str, v: &str, c: &str) {
    println!("  {DIM}{l:<36}{RESET} {c}{v}{}", if c.is_empty() { "" } else { RESET });
}

#[derive(Default)]
struct Session {
    file: String,
    utc_dir: String,
    error: bool,
    start: Option<i64>,
    end: Option<i64>,
    device: String,
    snr: Option<f64>,
    data: bool,
    metrics: bool,
    ppg: bool,
    imu: bool,
    size: u64,
}

#[derive(Default, Clone, Copy)]
struct Counts {
    csv: usize,
    parquet: usize,
    metrics: usize,
    ppg: usize,
    imu: usize,
    log: usize,
    db: usize,
    hnsw: usize,
    metrics_cache: usize,
    meta: usize,
}

/// `health`: what is in ~/.skill (sessions per day, files per kind, indices,
/// models), and what is missing, for debugging session listing and history.
pub fn health(_: Vec<String>) -> Result<()> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let skill = std::env::var_os("SKILL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".skill"));
    if !skill.exists() {
        println!("{RED}~/.skill not found at {}{RESET}", skill.display());
        return Err(util::exit(1));
    }
    let offset_min = Local::now().offset().local_minus_utc() / 60;
    println!("{BOLD}NeuroSkill™ Health Report{RESET}");
    println!("{DIM}{}{RESET}", skill.display());
    println!(
        "{DIM}Timezone: UTC{:+}h  Local: {}{RESET}",
        offset_min as f64 / 60.0,
        Local::now().format("%Y-%m-%d %H:%M:%S")
    );

    let mut days: Vec<String> = fs::read_dir(&skill)?
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.len() == 8 && n.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    days.sort();

    let mut sessions: Vec<Session> = vec![];
    let mut per_day: Vec<(String, usize, Counts, u64)> = vec![];
    let mut tot = Counts::default();
    let mut tot_bytes = 0;
    for day in &days {
        let dp = skill.join(day);
        let mut files: Vec<String> = fs::read_dir(&dp)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        let mut c = Counts::default();
        let mut bytes = 0;
        let mut n = 0;
        let exists = |f: &str| !f.is_empty() && dp.join(f).exists();
        for f in &files {
            bytes += fs::metadata(dp.join(f)).map(|m| m.len()).unwrap_or(0);
            if (f.starts_with("exg_") || f.starts_with("muse_"))
                && f.ends_with(".json")
                && !f.ends_with("_metrics_cache.json")
            {
                n += 1;
                let mut s = Session {
                    file: f.clone(),
                    utc_dir: day.clone(),
                    ..Default::default()
                };
                match util::read_json(dp.join(f)) {
                    Ok(j) => {
                        let csv = j["csv_file"].as_str().unwrap_or("").to_string();
                        let alt = |suffix: &str| {
                            csv.strip_suffix(".csv")
                                .map(|b| format!("{b}{suffix}"))
                                .unwrap_or_default()
                        };
                        let pq = alt(".parquet");
                        s.data = exists(&csv) || exists(&pq);
                        s.metrics = exists(&alt("_metrics.csv")) || exists(&alt("_metrics.parquet"));
                        s.ppg = exists(&alt("_ppg.csv")) || exists(&alt("_ppg.parquet"));
                        s.imu = exists(&alt("_imu.csv")) || exists(&alt("_imu.parquet"));
                        let sized = if exists(&pq) { &pq } else { &csv };
                        s.size = fs::metadata(dp.join(sized)).map(|m| m.len()).unwrap_or(0);
                        s.start = j["session_start_utc"].as_i64();
                        s.end = j["session_end_utc"].as_i64();
                        s.device = j["device"]["name"]
                            .as_str()
                            .or(j["device_name"].as_str())
                            .unwrap_or("")
                            .to_string();
                        s.snr = j["avg_snr_db"].as_f64();
                    }
                    Err(_) => s.error = true,
                }
                sessions.push(s);
            }
            let kind = |k: &str| f.contains(k);
            let side = kind("_metrics") || kind("_ppg") || kind("_imu");
            if f.ends_with(".csv") && !side {
                c.csv += 1;
            }
            if f.ends_with(".parquet") && !side {
                c.parquet += 1;
            }
            c.metrics += usize::from(kind("_metrics.csv") || kind("_metrics.parquet"));
            c.ppg += usize::from(kind("_ppg.csv") || kind("_ppg.parquet"));
            c.imu += usize::from(kind("_imu.csv") || kind("_imu.parquet"));
            c.log += usize::from(f.starts_with("log_") && f.ends_with(".txt"));
            // Day stores: eeg.skdb, or an older eeg.duckdb / eeg.sqlite awaiting import.
            c.db += usize::from(f.ends_with(".skdb") || f.ends_with(".duckdb") || f.ends_with(".sqlite"));
            c.hnsw += usize::from(f.ends_with(".hnsw"));
            c.metrics_cache += usize::from(f.ends_with("_metrics_cache.json"));
            c.meta += usize::from(f.ends_with(".meta.jsonl"));
        }
        for (t, v) in [
            (&mut tot.csv, c.csv),
            (&mut tot.parquet, c.parquet),
            (&mut tot.metrics, c.metrics),
            (&mut tot.ppg, c.ppg),
            (&mut tot.imu, c.imu),
            (&mut tot.log, c.log),
            (&mut tot.db, c.db),
            (&mut tot.hnsw, c.hnsw),
            (&mut tot.metrics_cache, c.metrics_cache),
            (&mut tot.meta, c.meta),
        ] {
            *t += v;
        }
        tot_bytes += bytes;
        per_day.push((day.clone(), n, c, bytes));
    }
    let days_with = per_day.iter().filter(|d| d.1 > 0).count();

    section("Overview");
    row("Day directories", &days.len().to_string(), CYAN);
    row("Days with sessions", &format!("{days_with} / {}", days.len()), GREEN);
    row("Total sessions", &sessions.len().to_string(), CYAN);
    row(
        "Date range (UTC dirs)",
        &days
            .first()
            .map(|f| format!("{f} → {}", days.last().unwrap()))
            .unwrap_or_else(|| "none".into()),
        "",
    );
    row("Recording data size", &fmt_b(tot_bytes), "");

    section("File Counts");
    for (l, v) in [
        ("EEG data (CSV)", tot.csv),
        ("EEG data (Parquet)", tot.parquet),
        ("Metrics files", tot.metrics),
        ("Metrics cache (JSON)", tot.metrics_cache),
        ("PPG files", tot.ppg),
        ("IMU files", tot.imu),
        ("Meta JSONL files", tot.meta),
        ("Log files", tot.log),
        ("Day stores (eeg.skdb)", tot.db),
        ("HNSW indices (per-day)", tot.hnsw),
    ] {
        row(l, &v.to_string(), "");
    }

    section("Per-Day Breakdown");
    let local_days = {
        let mut by_local: std::collections::BTreeMap<String, Vec<&Session>> = Default::default();
        for s in sessions.iter().filter(|s| s.start.is_some()) {
            by_local.entry(fmt_day(s.start.unwrap())).or_default().push(s);
        }
        println!(
            "\n  {DIM}Local days (from session timestamps): {}{RESET}",
            by_local.len()
        );
        println!(
            "  {DIM}{:<12} {:<10} {:<14} {:<30} Files{RESET}",
            "Local Day", "Sessions", "Duration", "Time Range"
        );
        println!("  {DIM}{}{RESET}", "─".repeat(90));
        for (day, list) in by_local.iter_mut().rev() {
            list.sort_by_key(|s| s.start);
            let total: i64 = list.iter().map(|s| s.end.zip(s.start).map_or(0, |(e, b)| e - b)).sum();
            let range = match (list[0].start, list.last().unwrap().end) {
                (Some(a), Some(b)) => format!("{} → {}", fmt_ts(a), fmt_ts(b)),
                _ => "?".into(),
            };
            let mut flags = vec![];
            if !list.iter().all(|s| s.data) {
                flags.push(format!("{RED}missing-data{RESET}"));
            }
            if !list.iter().all(|s| s.metrics) {
                flags.push(format!("{YELLOW}missing-metrics{RESET}"));
            }
            if list.iter().any(|s| s.ppg) {
                flags.push("ppg".into());
            }
            if list.iter().any(|s| s.imu) {
                flags.push("imu".into());
            }
            println!(
                "  {CYAN}{day}{RESET}     {:<10} {:<14} {range:<30} {}",
                list.len(),
                fmt_dur(total),
                flags.join(" ")
            );
        }
        by_local.len()
    };

    section("Per UTC-Dir Detail");
    println!(
        "  {DIM}{:<10} {:<5} {:<4} {:<4} {:<4} {:<4} {:<4} {:<4} {:<4} {:<5} Size{RESET}",
        "Dir", "Sess", "CSV", "PQ", "Met", "PPG", "IMU", "Log", "DB", "HNSW"
    );
    println!("  {DIM}{}{RESET}", "─".repeat(75));
    for (day, n, c, bytes) in &per_day {
        let (on, off) = if *n > 0 { ("", "") } else { (DIM, RESET) };
        println!(
            "  {on}{day:<10} {n:<5} {:<4} {:<4} {:<4} {:<4} {:<4} {:<4} {:<4} {:<5} {}{off}",
            c.csv,
            c.parquet,
            c.metrics,
            c.ppg,
            c.imu,
            c.log,
            c.db,
            c.hnsw,
            fmt_b(*bytes)
        );
    }

    section("Session Detail (all sessions, newest first)");
    sessions.sort_by_key(|s| std::cmp::Reverse(s.start.unwrap_or(0)));
    println!(
        "  {DIM}{:<4} {:<10} {:<12} {:<22} {:<10} {:<14} {:<6} {:<6} {:<4} {:<4} {:<4} Size{RESET}",
        "#", "UTC Dir", "Local Day", "Start", "Duration", "Device", "SNR", "Data", "Met", "PPG", "IMU"
    );
    println!("  {DIM}{}{RESET}", "─".repeat(110));
    let mark = |b: bool, miss: &str| {
        if b {
            format!("{GREEN}✓{RESET}")
        } else {
            miss.to_string()
        }
    };
    for (i, s) in sessions.iter().enumerate() {
        if s.error {
            println!("  {RED}{:<4} {:<10} {} — parse error{RESET}", i + 1, s.utc_dir, s.file);
            continue;
        }
        let dur = s
            .end
            .zip(s.start)
            .map(|(e, b)| fmt_dur(e - b))
            .unwrap_or_else(|| "?".into());
        let device: String = s.device.chars().take(12).collect();
        let snr = s.snr.map(|v| format!("{v:.1}dB")).unwrap_or_else(|| "—".into());
        let (on, off) = if s.start.is_some() { ("", "") } else { (RED, RESET) };
        println!(
            "  {on}{:<4} {:<10} {:<12} {:<22} {dur:<10} {device:<14} {snr:<6} {}  {}  {}  {}  {}{off}",
            i + 1,
            s.utc_dir,
            s.start.map(fmt_day).unwrap_or_else(|| "?".into()),
            s.start.map(fmt_ts).unwrap_or_else(|| "no timestamp".into()),
            mark(s.data, &format!("{RED}✗{RESET}")),
            mark(s.metrics, &format!("{YELLOW}✗{RESET}")),
            mark(s.ppg, &format!("{DIM}—{RESET}")),
            mark(s.imu, &format!("{DIM}—{RESET}")),
            if s.size > 0 {
                fmt_b(s.size)
            } else {
                format!("{DIM}0{RESET}")
            },
        );
    }

    section("Data Integrity");
    let ok = |m: &str| row("✓", m, GREEN);
    let warn = |m: &str| row("⚠", m, YELLOW);
    let no_ts = sessions.iter().filter(|s| s.start.is_none()).count();
    let no_data = sessions.iter().filter(|s| !s.error && !s.data).count();
    let no_met = sessions.iter().filter(|s| !s.error && !s.metrics).count();
    let empty = per_day.iter().filter(|d| d.1 == 0).count();
    if no_ts > 0 {
        warn(&format!(
            "{no_ts} session(s) with NO timestamp — invisible in history views"
        ))
    } else {
        ok("All sessions have timestamps")
    }
    if no_data > 0 {
        warn(&format!(
            "{no_data} session(s) with JSON sidecar but NO data file (CSV/Parquet)"
        ))
    } else {
        ok("All sessions have data files")
    }
    if no_met > 0 {
        row("Info", &format!("{no_met} session(s) missing _metrics file"), YELLOW)
    } else {
        ok("All sessions have metrics files")
    }
    if empty > 0 {
        row("Info", &format!("{empty} day dir(s) with no sessions (log-only)"), DIM);
    }

    section("Timezone Debug");
    row("UTC offset", &format!("{offset_min} minutes east of UTC"), "");
    row("tzOffsetSecs for Rust", &(offset_min * 60).to_string(), "");
    if let (Some(newest), Some(oldest)) = (sessions.first(), sessions.last()) {
        if let (Some(a), Some(b)) = (newest.start, oldest.start) {
            row(
                "Newest session",
                &format!("{} (UTC dir {}, local {})", fmt_ts(a), newest.utc_dir, fmt_day(a)),
                "",
            );
            row(
                "Oldest session",
                &format!("{} (UTC dir {}, local {})", fmt_ts(b), oldest.utc_dir, fmt_day(b)),
                "",
            );
        }
    }

    section("Global Indices & Databases");
    for (f, label) in [
        ("eeg_global.hnsw", "EEG embedding index"),
        ("eeg_global_luna.hnsw", "EEG Luna index"),
        ("label_text_index.hnsw", "Label text HNSW"),
        ("label_eeg_index.hnsw", "Label EEG HNSW"),
        ("label_context_index.hnsw", "Label context HNSW"),
        ("screenshots.hnsw", "Screenshot CLIP HNSW"),
        ("screenshots_ocr.hnsw", "Screenshot OCR HNSW"),
    ] {
        match fs::metadata(skill.join(f)) {
            Ok(m) => ok(&format!("{label}: {}", fmt_b(m.len()))),
            Err(_) => row(label, "not found", DIM),
        }
    }
    for db in [
        "labels.sqlite",
        "hooks.sqlite",
        "health.sqlite",
        "activity.sqlite",
        "screenshots.sqlite",
        "chat_history.sqlite",
    ] {
        match fs::metadata(skill.join(db)) {
            Ok(m) => ok(&format!("{db}: {}", fmt_b(m.len()))),
            Err(_) => row(db, "not found", DIM),
        }
    }

    section("Models");
    let hf = std::env::var_os("HUGGINGFACE_HUB_CACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HF_HOME").map(|h| PathBuf::from(h).join("hub")))
        .unwrap_or_else(|| home.join(".cache/huggingface/hub"));
    if hf.exists() {
        let mut models: Vec<String> = fs::read_dir(&hf)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.starts_with("models--"))
            .collect();
        models.sort();
        row("HF hub cache", &hf.display().to_string(), "");
        row("Cached models", &models.len().to_string(), CYAN);
        for m in models {
            row(
                &format!("  {}", m.trim_start_matches("models--").replacen("--", "/", 1)),
                &fmt_b(dir_size(&hf.join(&m))),
                "",
            );
        }
    }
    let fe = skill.join("fastembed_cache");
    if fe.exists() {
        warn(&format!("Legacy fastembed_cache exists ({})", fmt_b(dir_size(&fe))));
    }
    if let Ok(cfg) = util::read_json(skill.join("model_config.json")) {
        let s = |v: &Value| match v {
            Value::String(s) => s.clone(),
            Value::Null => "?".into(),
            v => v.to_string(),
        };
        row("EXG model backend", &s(&cfg["model_backend"]), CYAN);
        row("EXG HF repo", &s(&cfg["hf_repo"]), "");
        row("EXG embed dim", &s(&cfg["embed_dim"]), "");
        row("EXG data norm", &s(&cfg["data_norm"]), "");
        if let Some(v) = cfg["luna_variant"].as_str() {
            row("Luna variant", v, "");
        }
    }

    section("Screenshots");
    let ss = skill.join("screenshots");
    if ss.exists() {
        let days: Vec<PathBuf> = fs::read_dir(&ss)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        let total: usize = days
            .iter()
            .map(|d| fs::read_dir(d).map(|r| r.count()).unwrap_or(0))
            .sum();
        row("Screenshot days", &days.len().to_string(), "");
        row("Total screenshots", &total.to_string(), CYAN);
        row("Screenshots size", &fmt_b(dir_size(&ss)), "");
    } else {
        row("Screenshots", "none", DIM);
    }

    section("Summary");
    row("Total ~/.skill size", &fmt_b(dir_size(&skill)), BOLD);
    row("Sessions", &format!("{} across {days_with} days", sessions.len()), "");
    row("Local days", &format!("{local_days} (from session timestamps)"), "");
    let modalities: Vec<String> = [("EEG", tot.csv + tot.parquet), ("PPG", tot.ppg), ("IMU", tot.imu)]
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| format!("{k}:{n}"))
        .collect();
    row(
        "Modalities",
        &if modalities.is_empty() {
            "none".into()
        } else {
            modalities.join("  ")
        },
        "",
    );
    println!();
    Ok(())
}

// ── icons ────────────────────────────────────────────────────────────────────

const PNG_TARGETS: &[(&str, u32)] = &[
    ("32x32.png", 32),
    ("128x128.png", 128),
    ("128x128@2x.png", 256),
    ("icon.png", 512),
    ("Square30x30Logo.png", 30),
    ("Square44x44Logo.png", 44),
    ("Square71x71Logo.png", 71),
    ("Square89x89Logo.png", 89),
    ("Square107x107Logo.png", 107),
    ("Square142x142Logo.png", 142),
    ("Square150x150Logo.png", 150),
    ("Square284x284Logo.png", 284),
    ("Square310x310Logo.png", 310),
    ("StoreLogo.png", 50),
];
const ICO_SIZES: [u32; 4] = [16, 32, 48, 256];
const ICNS_TYPES: [(&[u8; 4], u32); 7] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"icp6", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
];

/// `icons <image>`: every app icon in app/icons/ (PNGs, multi-size .ico and
/// .icns) from one SVG (rsvg-convert) or PNG/JPEG (ImageMagick) source. The
/// tray icons are hand-made and left alone.
pub fn icons(args: Vec<String>) -> Result<()> {
    let Some(src) = args.first() else {
        eprintln!("Usage: cargo xtask icons <source.svg|png|jpg>");
        return Err(util::exit(1));
    };
    let src = fs::canonicalize(src).map_err(|e| anyhow::anyhow!("Source file not found: {src}: {e}"))?;
    let svg = src.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let im = if svg {
        if !util::have("rsvg-convert") {
            bail!("rsvg-convert not found — required for SVG sources.\n  macOS : brew install librsvg\n  Debian: apt install librsvg2-bin");
        }
        String::new()
    } else {
        ["magick", "convert"].into_iter().find(|c| util::have(c)).map(String::from).ok_or_else(|| {
            anyhow::anyhow!("ImageMagick not found — required for PNG/JPEG sources.\n  macOS : brew install imagemagick\n  Debian: apt install imagemagick")
        })?
    };
    let src_s = src.to_string_lossy().into_owned();
    let raster = |out: &Path, size: u32| -> Result<()> {
        let o = out.to_string_lossy().into_owned();
        let n = size.to_string();
        let sq = format!("{size}x{size}");
        if svg {
            util::out_checked(&["rsvg-convert", "-w", &n, "-h", &n, &src_s, "-o", &o])?;
        } else {
            // Fit inside the square, pad with transparency: no distortion.
            util::out_checked(&[
                &im,
                &src_s,
                "-resize",
                &sq,
                "-background",
                "none",
                "-gravity",
                "center",
                "-extent",
                &sq,
                &o,
            ])?;
        }
        Ok(())
    };
    let dir = util::root().join("app/icons");
    fs::create_dir_all(&dir)?;
    for (f, size) in PNG_TARGETS {
        raster(&dir.join(f), *size)?;
    }
    let tmp = tempdir()?;
    let layer = |size: u32| -> Result<Vec<u8>> {
        let p = tmp.join(format!("{size}.png"));
        raster(&p, size)?;
        Ok(fs::read(p)?)
    };

    // ICO: header, a 16-byte entry per PNG, then the PNGs.
    let pngs: Vec<Vec<u8>> = ICO_SIZES.iter().map(|&s| layer(s)).collect::<Result<_>>()?;
    let mut ico = vec![0, 0, 1, 0];
    ico.extend((pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len() as u32;
    for (png, &size) in pngs.iter().zip(&ICO_SIZES) {
        let s = if size >= 256 { 0 } else { size as u8 };
        ico.extend([s, s, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((png.len() as u32).to_le_bytes());
        ico.extend(offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        ico.extend(png);
    }
    util::write(dir.join("icon.ico"), ico)?;

    // ICNS: "icns" + total size, then (type, size, PNG) per layer.
    let mut body = vec![];
    for (code, size) in ICNS_TYPES {
        let png = layer(size)?;
        body.extend(code);
        body.extend((8 + png.len() as u32).to_be_bytes());
        body.extend(png);
    }
    let mut icns = b"icns".to_vec();
    icns.extend((8 + body.len() as u32).to_be_bytes());
    icns.extend(body);
    util::write(dir.join("icon.icns"), icns)?;
    let _ = fs::remove_dir_all(&tmp);
    println!(
        "wrote {} PNGs, icon.ico and icon.icns to {}",
        PNG_TARGETS.len(),
        dir.display()
    );
    Ok(())
}

fn tempdir() -> Result<PathBuf> {
    let p = std::env::temp_dir().join(format!("xtask-icons-{}", std::process::id()));
    fs::create_dir_all(&p)?;
    Ok(p)
}

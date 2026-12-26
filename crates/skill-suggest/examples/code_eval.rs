//! How good the code model is on a real workspace: build it, then at random
//! points in its files ask for a completion and compare with what is there.
//!
//! `cargo run --release -p skill-suggest --example code_eval -- ROOT [N] [CODE.rlxts]`
//!
//! With a tiny code GPT, it is also asked where the index has nothing (as
//! the daemon does), and scored the same way.

use std::path::PathBuf;
use std::time::Instant;

use skill_suggest::code::{language_of, CodeIndex};

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).expect("ROOT"));
    let n: usize = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(400);
    let gpt = std::env::args()
        .nth(3)
        .map(|p| skill_suggest::gpt::TinyGpt::load(std::path::Path::new(&p)).expect("a checkpoint"));
    let (mut g_asked, mut g_offered, mut g_right) = (0usize, 0usize, 0usize);
    let mut g_ms = Vec::new();

    // Sample lines deterministically from the same files.
    let mut files = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir()
                && !name.starts_with('.')
                && !["target", "node_modules", "dist", "out", "vendor"].contains(&name.as_str())
            {
                stack.push(p);
            } else if language_of(&p).is_some() {
                files.push(p);
            }
        }
    }
    files.sort();
    // Held out: every 17th file is tested, never learned from.
    let test: Vec<PathBuf> = files.iter().step_by(17).cloned().collect();
    let t0 = Instant::now();
    let min_count: u32 = std::env::var("MIN_COUNT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);
    let min_share: f64 = std::env::var("MIN_SHARE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.8);
    let mut index = CodeIndex::default().with_confidence(min_count, min_share);
    let mut bytes = 0usize;
    for f in files.iter().filter(|f| !test.contains(f)) {
        if let (Ok(t), Some(lang)) = (std::fs::read_to_string(f), language_of(f)) {
            if t.len() < 512 * 1024 {
                bytes += t.len();
                index.learn(lang, &t);
            }
        }
    }
    println!(
        "learned {:.1} MB from {} files in {:.2?}; testing on {} held-out files",
        bytes as f64 / 1e6,
        files.len() - test.len(),
        t0.elapsed(),
        test.len()
    );
    let files = test;
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut rnd = |m: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % m.max(1) as u64) as usize
    };
    let (mut asked, mut offered, mut exact, mut prefix, mut chars_ok, mut chars_offered) = (0, 0, 0, 0, 0usize, 0usize);
    let mut ms = Vec::new();
    while asked < n && !files.is_empty() {
        let f = &files[rnd(files.len())];
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() < 5 {
            continue;
        }
        let li = 3 + rnd(lines.len() - 3);
        let line = lines[li];
        if line.trim().len() < 8 {
            continue;
        }
        let cut = line.len() - line.trim_start().len() + rnd(line.trim().len() - 2) + 1;
        if !line.is_char_boundary(cut) {
            continue;
        }
        let before = format!("{}\n{}", lines[..li].join("\n"), &line[..cut]);
        let truth = &line[cut..];
        let lang = language_of(f).unwrap();
        asked += 1;
        let t = Instant::now();
        // FILE=1: the file being edited first, as the daemon does with what
        // the editor sends (before the cursor, and the rest of the file).
        let got = if std::env::var_os("FILE").is_some() {
            let after = lines[li + 1..].join("\n");
            index.complete_with_file(lang, &before, &format!("{before}\n{after}"))
        } else {
            index.complete(lang, &before)
        };
        ms.push(t.elapsed().as_secs_f64() * 1e3);
        if got.is_none() {
            if let Some(m) = &gpt {
                g_asked += 1;
                let mark = if lang == "python" { "#" } else { "//" };
                let name = f.file_name().unwrap().to_string_lossy();
                let tail: String = before
                    .chars()
                    .rev()
                    .take(1500)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let t = Instant::now();
                let out = m.continue_text(&format!("{mark} {lang}: {name}\n{tail}"), 24, |t| t.contains('\n'));
                g_ms.push(t.elapsed().as_secs_f64() * 1e3);
                let out = out.split('\n').next().unwrap_or("").trim_end().to_string();
                if out.chars().any(char::is_alphanumeric) {
                    g_offered += 1;
                    if truth.starts_with(&out) {
                        g_right += 1;
                    }
                }
            }
        }
        if let Some(g) = got {
            offered += 1;
            chars_offered += g.len();
            if truth.trim_end() == g.trim_end() {
                exact += 1;
            }
            if truth.starts_with(&g) {
                prefix += 1;
                chars_ok += g.len();
            }
        }
    }
    ms.sort_by(f64::total_cmp);
    let pct = |a: usize, b: usize| 100.0 * a as f64 / b.max(1) as f64;
    println!(
        "asked {asked}: offered {offered} ({:.0}%); of those correct (a prefix of what follows) {prefix} ({:.0}%), whole rest of line {exact}; chars right {:.0}% of offered",
        pct(offered, asked),
        pct(prefix, offered),
        pct(chars_ok, chars_offered)
    );
    println!(
        "latency p50 {:.2} ms, p95 {:.2} ms",
        ms[ms.len() / 2],
        ms[ms.len() * 95 / 100]
    );
    if !g_ms.is_empty() {
        g_ms.sort_by(f64::total_cmp);
        println!(
            "gpt where the index had nothing: asked {g_asked}, offered {g_offered} ({:.0}%), right {g_right} ({:.0}% of offered); p50 {:.1} ms",
            pct(g_offered, g_asked),
            pct(g_right, g_offered),
            g_ms[g_ms.len() / 2]
        );
    }
}

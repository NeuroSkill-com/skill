//! How long a suggestion takes, per keystroke: question completion over a
//! corpus, and code completion with the file's own model.
//!
//! `cargo run --release -p skill-suggest --example suggest_bench -- QUESTIONS.txt FILE.rs`

use std::time::Instant;

use skill_suggest::{code::CodeIndex, text};

fn time(label: &str, n: usize, mut f: impl FnMut(usize)) {
    let mut ms: Vec<f64> = (0..n)
        .map(|i| {
            let t = Instant::now();
            f(i);
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    println!(
        "{label:<44} p50 {:>7.3} ms   p95 {:>7.3} ms",
        ms[n / 2],
        ms[n * 95 / 100]
    );
}

fn main() {
    let q = std::fs::read_to_string(std::env::args().nth(1).expect("QUESTIONS.txt")).unwrap();
    let corpus: Vec<String> = q.lines().map(str::to_string).collect();
    let items: Vec<(&str, u32)> = corpus.iter().map(|q| (q.as_str(), 1)).collect();
    let drafts = [
        "How tired was I ",
        "What was my al",
        "Should I take a",
        "How did my mood change after",
        "Why is my fo",
        "Tell me how well did I sl",
    ];
    time("question, corpus read every time (before)", 600, |i| {
        std::hint::black_box(text::complete_weighted(drafts[i % drafts.len()], &items));
    });
    let questions = text::QuestionIndex::new(corpus.iter().map(|q| (q.clone(), 1)));
    time("question, index read once (now)", 600, |i| {
        std::hint::black_box(questions.complete(drafts[i % drafts.len()]));
    });
    let src = std::fs::read_to_string(std::env::args().nth(2).expect("FILE.rs")).unwrap();
    let cut = src.len() / 2;
    let cut = (cut..src.len())
        .find(|&i| src.is_char_boundary(i) && src.as_bytes()[i] == b'.')
        .unwrap_or(cut)
        + 1;
    let before = &src[..cut];
    let file = &src[cut.saturating_sub(20000)..(cut + 8000).min(src.len())];
    let index = CodeIndex::default();
    time(
        &format!("code, file learned every time ({} KB, before)", file.len() / 1000),
        300,
        |_| {
            std::hint::black_box(index.complete_with_file("rust", before, file));
        },
    );
    let model = skill_suggest::code::FileModel::new(file);
    time("code, file learned once (now)", 300, |_| {
        std::hint::black_box(index.complete_with("rust", before, &model));
    });
}

//! Continue text with a tiny GPT checkpoint, greedily, as the daemon does.
//!
//! `cargo run --release -p skill-suggest --example gpt -- MODEL.rlxts "prompt" [TOKENS]`

use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let model = skill_suggest::gpt::TinyGpt::load(std::path::Path::new(&args[1])).expect("a checkpoint");
    let prompt = args[2].replace("\\n", "\n");
    let tokens: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(24);
    let t0 = Instant::now();
    let out = model.continue_text(&prompt, tokens, |_| false);
    let dt = t0.elapsed();
    println!("{out:?}");
    eprintln!(
        "{tokens} tokens in {dt:.2?} ({:.2} ms/token)",
        dt.as_secs_f64() * 1e3 / tokens as f64
    );
}

//! How good the Ask box's suggestions are on questions they did not learn
//! from: every 10th question of a corpus is held out, cut at a random point,
//! and completed — by the local model alone, then with a tiny GPT after it
//! (gated as the daemon gates it). A completion is right when it is a prefix
//! of what the question goes on to say (any case).
//!
//! `cargo run --release -p skill-suggest --example question_eval -- QUESTIONS.txt [MODEL.rlxts]`
//! (train the model on `QUESTIONS.txt.train`, written here, for a fair score).

use skill_suggest::text;

fn main() {
    let path = std::env::args().nth(1).expect("QUESTIONS.txt");
    let all: Vec<String> = std::fs::read_to_string(&path)
        .expect("questions")
        .lines()
        .map(str::to_string)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let (mut train, mut test) = (Vec::new(), Vec::new());
    for (i, q) in all.into_iter().enumerate() {
        if i % 10 == 9 {
            test.push(q);
        } else {
            train.push(q);
        }
    }
    std::fs::write(format!("{path}.train"), train.join("\n") + "\n").expect("write the training split");
    let gpt = std::env::args()
        .nth(2)
        .map(|p| skill_suggest::gpt::TinyGpt::load(std::path::Path::new(&p)).expect("a checkpoint"));
    let mut corpus = train.clone();
    corpus.extend(text::BANK.iter().map(|s| s.to_string()));
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = |m: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % m.max(1) as u64) as usize
    };
    let (mut asked, mut l_off, mut l_ok, mut g_off, mut g_ok) = (0, 0, 0, 0, 0);
    for q in &test {
        let n = q.chars().count();
        if n < 8 {
            continue;
        }
        let cut = 3 + rnd(n - 5);
        let typed: String = q.chars().take(cut).collect();
        let truth: String = q.chars().skip(cut).collect();
        asked += 1;
        let right = |c: &str| truth.to_lowercase().starts_with(&c.to_lowercase()) && !c.trim().is_empty();
        if let Some(c) = text::complete(&typed, &corpus) {
            l_off += 1;
            if right(&c) {
                l_ok += 1;
            }
            continue;
        }
        if let Some(m) = &gpt {
            let out = m.continue_text(&format!("\n{typed}"), 24, |t| t.contains(['\n', '?']));
            let out = out.split('\n').next().unwrap_or("");
            if let Some(end) = out.find('?') {
                let c = &out[..=end];
                if c.chars().any(char::is_alphanumeric) && text::words_known(&typed, c, &corpus) {
                    g_off += 1;
                    if right(c) {
                        g_ok += 1;
                    }
                }
            }
        }
    }
    let pct = |a: usize, b: usize| 100.0 * a as f64 / b.max(1) as f64;
    println!(
        "held out {asked}: local offered {l_off} ({:.0}%), right {l_ok} ({:.0}% of offered)",
        pct(l_off, asked),
        pct(l_ok, l_off)
    );
    if gpt.is_some() {
        println!(
            "  gpt where local had nothing: offered {g_off} ({:.0}% of asked), right {g_ok} ({:.0}% of offered)",
            pct(g_off, asked),
            pct(g_ok, g_off)
        );
        println!(
            "  together: a right suggestion for {:.0}% of questions (local alone {:.0}%)",
            pct(l_ok + g_ok, asked),
            pct(l_ok, asked)
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! The Ask box's dropdown: questions for what is being typed, streamed in
//! two tiers (`POST /v1/llm/suggest-related/stream`, server-sent events):
//!
//! 1. **quick**, at once: questions with the words typed in them (the last
//!    word as its beginning), or — nothing typed yet — the user's most asked
//!    questions, then a few to start with. No model, well under a millisecond.
//! 2. **meaning**, a few milliseconds later: the questions nearest what is
//!    typed by meaning ("am I concentrating" finds "How focused am I right
//!    now?"), under a small sentence embedder of its own, bge-small-en-v1.5
//!    (33M parameters, 384 dimensions), apart from the labels' larger model.
//!    It replaces the quick list. (`warming` instead while the model loads.)
//!
//! Every event names the draft it is for, so a client drops those for older
//! text. `POST /v1/llm/suggest-related` answers once, with the best tier.
//!
//! The questions: the user's own (with how many times each was asked), the
//! bank the suggestions use, [`IDEAS`] (what this app can be asked), and the
//! generated ones. A row's order is one score — how near, plus a little for
//! each time it was asked before — and its `likely` how much of the rows'
//! total that score is (a softmax), shown as a percentage.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures::stream::{Stream, StreamExt};
use skill_daemon_state::SharedTextEmbedder;

use crate::state::AppState;

/// The small embedder, by its Hugging Face repo.
/// (all-MiniLM-L6-v2 was tried first: under rlx it rates every pair of
/// sentences alike, 0.85 for sleep against a pizza recipe, on CPU and Metal.)
pub(crate) const MODEL: &str = "BAAI/bge-small-en-v1.5";
/// How many questions are ranked at most (the user's own first).
const MOST_CANDIDATES: usize = 900;
/// Below this cosine similarity a question is not offered by meaning.
/// bge-small rates unrelated questions about 0.65-0.73 alike, related ones
/// 0.78-0.88.
const LEAST_SIMILAR: f32 = 0.74;
/// A half-typed word ("am I conc") brings every score down, so what stands
/// out from the rest counts too: `ABOVE_MEDIAN` over the median, down to
/// `LEAST_SIMILAR_EVER`.
const LEAST_SIMILAR_EVER: f32 = 0.70;
const ABOVE_MEDIAN: f32 = 0.13;
/// How spread out `likely` is: by meaning (cosine), and by the words typed.
const MEANING_TEMPERATURE: f32 = 0.02;
const QUICK_TEMPERATURE: f32 = 0.15;

/// Questions this app can answer, to offer before (and besides) the user's
/// own: embedded once, with the rest.
pub(crate) const IDEAS: &[&str] = &[
    // Focus and attention
    "How focused am I right now?",
    "How long have I been focused?",
    "When was my longest stretch of deep focus today?",
    "What time of day do I focus best?",
    "Which day this week was I most focused?",
    "How does my focus today compare with my average?",
    "Am I more focused in the morning or the afternoon?",
    "How often did my focus drop this afternoon?",
    "What broke my focus the most today?",
    "How many minutes of deep work did I do this week?",
    "Was I in a flow state today?",
    "When did I last get into flow?",
    "How long does it take me to get focused after a break?",
    "Does music help my focus?",
    "Am I focused enough to start a hard task?",
    "Which hour should I keep for deep work tomorrow?",
    // Calm, stress and mood
    "How calm am I right now?",
    "Am I stressed right now?",
    "When was I most stressed today?",
    "What is my stress level compared with yesterday?",
    "How did my mood change today?",
    "When was I most relaxed this week?",
    "Did my meditation lower my stress?",
    "How long did it take me to calm down after the meeting?",
    "What helps me relax the fastest?",
    "Is my stress going up this week?",
    // Fatigue and energy
    "How tired am I right now?",
    "When did I start getting tired today?",
    "Should I take a break now?",
    "How long since my last break?",
    "Am I drowsy?",
    "When is my energy lowest during the day?",
    "Do I get tired after lunch?",
    "How much cognitive load am I under right now?",
    "Was today mentally harder than yesterday?",
    // Sleep
    "How did I sleep last night?",
    "How much deep sleep did I get?",
    "How much REM sleep did I get?",
    "How long did it take me to fall asleep?",
    "How many times did I wake up last night?",
    "How does last night compare with my usual sleep?",
    "What was my sleep like this week?",
    "Did I get enough sleep?",
    "When should I go to bed tonight?",
    "Does a late screen session change how I sleep?",
    // Brain signals
    "What are my alpha waves doing right now?",
    "Show my brain bands for the last hour.",
    "How strong is my theta right now?",
    "What is my alpha peak frequency?",
    "How did my beta change while I worked?",
    "Is my frontal alpha asymmetry positive?",
    "What does my EEG say about my state right now?",
    "Which brain band changed most today?",
    "How noisy is my EEG signal right now?",
    // Heart and body
    "What is my heart rate right now?",
    "What is my heart rate variability today?",
    "How does my HRV compare with last week?",
    "Did my heart rate go up when I was stressed?",
    "How is my breathing rate?",
    "What is my blood oxygen?",
    "How active was I today?",
    "When was my heart rate highest today?",
    // Sessions and recordings
    "Summarize my last recording.",
    "How long did I record today?",
    "What happened in my last session?",
    "Compare my last two sessions.",
    "Which session this week had the best focus?",
    "Show my focus over the last hour.",
    "How many sessions did I record this week?",
    "Was there anything unusual in today's recording?",
    "When did I last record?",
    "Find moments like right now in my past recordings.",
    "When was my brain in a similar state before?",
    // Days and weeks
    "Summarize my day.",
    "Summarize my week.",
    "How was today compared with yesterday?",
    "Compare this week with last week.",
    "What was my best day this week?",
    "What was my worst day this month?",
    "What changed most this month?",
    "Give me my brain report for today.",
    "What trends do you see in my data?",
    // Work and activity
    "Which apps distract me the most?",
    "Which files did I focus on most?",
    "What was I working on when I was most focused?",
    "How long did I work without a break?",
    "Which project took the most of my attention?",
    "How much time did I spend in meetings?",
    "When do I switch tasks the most?",
    "How often did I check messages today?",
    "Which websites break my focus?",
    "How focused was I while coding?",
    "What did I do in the hour before I got tired?",
    // Labels, screenshots and notes
    "Show my labels from today.",
    "When did I label myself as stressed?",
    "What was on my screen when I was most focused?",
    "Find screenshots from when I was stressed.",
    "What did I note during my last session?",
    "Which labels come with my best focus?",
    // Calibration and the device
    "Is my signal quality good?",
    "Is my headset fitted well?",
    "Which electrodes have a bad contact?",
    "Is my headset's battery low?",
    "Should I calibrate again?",
    "How do I improve my signal?",
    "Which device am I using?",
    // Habits and effects
    "Did coffee change my focus?",
    "Does exercise improve my focus?",
    "What helps me focus?",
    "What breaks my focus?",
    "Do I focus better after a walk?",
    "How does meditation change my brain state?",
    "Does a nap help me afterwards?",
    "How does my focus change on days I sleep badly?",
    "What are my healthiest habits according to my data?",
    // Help me now
    "Give me a breathing exercise.",
    "Help me get back into focus.",
    "Help me wind down for sleep.",
    "Guide me through a short meditation.",
    "Start a focus timer.",
    "What should I work on next?",
    "Plan my day around my energy.",
    "When should I schedule my hardest task tomorrow?",
    "Remind me to take a break in 25 minutes.",
    "Tell me how to reduce my stress right now.",
    // Meetings and calls
    "How focused was I in my last meeting?",
    "Do meetings drain my energy?",
    "How long does it take me to recover after a call?",
    "Was I stressed during today's calls?",
    "Which meeting was the hardest for me today?",
    "Should I move my meetings to the afternoon?",
    // Learning and reading
    "How well was I paying attention while reading?",
    "Am I in a good state to learn something new?",
    "When do I study best?",
    "How long can I read before my focus fades?",
    "Did I remember better when I was calm?",
    "How focused was I during my course today?",
    // Exercise and movement
    "How did my workout change my focus?",
    "Am I calmer after a run?",
    "Should I exercise before deep work?",
    "How long does the effect of exercise last on my focus?",
    "Did I move enough today?",
    "How does my heart rate recover after exercise?",
    // Meditation and breathing
    "How deep was my last meditation?",
    "Which meditation helps me the most?",
    "How long should I meditate to calm down?",
    "Did breathing exercises lower my heart rate?",
    "How has my meditation improved this month?",
    "Am I relaxed enough to meditate now?",
    "Guide me through box breathing.",
    // Caffeine and food
    "When does coffee stop helping my focus?",
    "Should I have another coffee?",
    "Does lunch make me sleepy?",
    "How does sugar affect my focus?",
    "Did skipping breakfast change my morning?",
    "How late can I have coffee without hurting my sleep?",
    // Screens and evenings
    "How much screen time did I have before bed?",
    "Does using my phone at night change my sleep?",
    "When should I stop working tonight?",
    "Am I winding down this evening?",
    "How tense was I during my last video call?",
    // Mood and feelings
    "Am I happier today than yesterday?",
    "When did my mood dip today?",
    "What lifts my mood?",
    "Have I been anxious this week?",
    "Am I more irritable when tired?",
    "How does my mood follow my sleep?",
    "Log that I feel anxious right now.",
    // Goals and progress
    "Am I reaching my focus goal this week?",
    "How close am I to my deep work goal today?",
    "Set a goal of four hours of focus a day.",
    "How has my focus improved over the last month?",
    "What should I change to focus better?",
    "Which habit made the biggest difference?",
    // Comparisons over time
    "Compare this month with last month.",
    "How does today compare with my best day?",
    "Is my sleep better than a month ago?",
    "Compare my mornings with my evenings.",
    "How do weekdays compare with weekends?",
    "Compare my focus before and after lunch.",
    "How has my stress changed since last week?",
    // Brain and body detail
    "What is my theta to beta ratio?",
    "How variable was my focus this hour?",
    "Which channel has the most alpha?",
    "How did my heart and brain change together?",
    "Was I relaxed with my eyes closed?",
    "How synchronized were my brain waves?",
    "What does my brain state look like in 3D?",
    "Show me moments when my brain looked like it does now.",
    // Work patterns
    "What time do I usually start focusing?",
    "How many deep work blocks did I do today?",
    "How long are my focus sessions usually?",
    "Do I focus better at home or in the office?",
    "Which tasks put me in flow?",
    "When am I most likely to get distracted?",
    "How much of my day was shallow work?",
    "Which programming language do I focus best in?",
    // Breaks and rest
    "How long should my next break be?",
    "Did my last break help?",
    "When did I last rest my eyes?",
    "Am I working too long without breaks?",
    "What kind of break helps me most?",
    "Remind me to stand up every hour.",
    // The headset and setup
    "Why is my signal noisy?",
    "Which sensor needs adjusting?",
    "Is my headset connected?",
    "How long will my headset battery last?",
    "How do I pair a new headset?",
    "Can I use two devices at once?",
    "Should I wet the electrodes?",
    // Data and privacy
    "Where is my data stored?",
    "How much data have I recorded?",
    "Export my last session.",
    "Delete today's recording.",
    "Which apps can see my data?",
    "How do I back up my recordings?",
    // Planning
    "Plan a focused morning for me.",
    "When should I do my email?",
    "What is the best time for a meeting tomorrow?",
    "How should I split my day between deep and shallow work?",
    "When should I take a long break today?",
    "Make a plan to sleep better this week.",
    // Explain
    "What does relaxation mean in my scores?",
    "What is cognitive load?",
    "What is heart rate variability?",
    "What do alpha waves mean?",
    "How is my focus score calculated?",
    "What is a flow state?",
    "What does drowsiness measure?",
    "Why does my score change when I move?",
];

/// What the dropdown offers before anything is typed, after the user's own
/// most asked: one of each kind of question.
pub(crate) const STARTERS: &[&str] = &[
    "How focused am I right now?",
    "How did I sleep last night?",
    "Am I stressed right now?",
    "Should I take a break now?",
    "Summarize my day.",
    "Which apps distract me the most?",
    "Give me a breathing exercise.",
    "Is my signal quality good?",
];

#[derive(Debug, serde::Deserialize)]
pub(crate) struct RelatedRequest {
    #[serde(default)]
    draft: String,
    #[serde(default)]
    k: Option<usize>,
}

/// One question that can be offered.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate {
    pub text: String,
    /// `history` (asked before), `bank`, `idea` or `generated`.
    pub source: &'static str,
    /// Times asked before (0 for the rest).
    pub times: u32,
}

/// A question offered: how near it is, and how likely it is the one meant.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offered {
    pub text: String,
    pub source: &'static str,
    pub times: u32,
    pub score: f32,
    pub likely: f32,
}

impl Offered {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "text": self.text, "source": self.source, "times": self.times,
            "score": self.score, "likely": self.likely,
        })
    }
}

fn embedder(state: &AppState) -> &'static SharedTextEmbedder {
    static EMBEDDER: OnceLock<SharedTextEmbedder> = OnceLock::new();
    EMBEDDER.get_or_init(|| {
        let e = SharedTextEmbedder::new();
        e.set_model_code(MODEL);
        // (the device the labels' embedder was given; it falls back by itself)
        e.set_rlx_device(&state.text_embedder.rlx_device());
        // Questions are short: one graph for every keystroke (see
        // `set_fixed_shape`), 32 tokens wide.
        e.set_rlx_max_seq(32);
        e.set_fixed_shape(true);
        e
    })
}

/// Each question's vector, once made.
fn vectors() -> &'static Mutex<HashMap<String, Vec<f32>>> {
    static VECTORS: OnceLock<Mutex<HashMap<String, Vec<f32>>>> = OnceLock::new();
    VECTORS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na <= 0.0 || nb <= 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// A little for each time a question was asked before (diminishing).
fn asked_boost(times: u32) -> f32 {
    (1.0 + times as f32).ln()
}

/// `likely` for each score: a softmax at `temperature`.
fn likelihoods(scores: &[f32], temperature: f32) -> Vec<f32> {
    let top = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let e: Vec<f32> = scores.iter().map(|s| ((s - top) / temperature).exp()).collect();
    let sum: f32 = e.iter().sum();
    e.iter().map(|x| if sum > 0.0 { x / sum } else { 0.0 }).collect()
}

/// The best `k` of `scored` (candidate, closeness, score), sorted, with
/// their likelihoods.
fn offer(mut scored: Vec<(&Candidate, f32, f32)>, k: usize, temperature: f32) -> Vec<Offered> {
    scored.sort_by(|a, b| b.2.total_cmp(&a.2));
    scored.truncate(k);
    let likely = likelihoods(&scored.iter().map(|s| s.2).collect::<Vec<_>>(), temperature);
    scored
        .into_iter()
        .zip(likely)
        .map(|((c, near, _), likely)| Offered {
            text: c.text.clone(),
            source: c.source,
            times: c.times,
            score: near,
            likely,
        })
        .collect()
}

/// Lowercased words, punctuation dropped.
fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Words that say little on their own: they count for less.
fn slight(w: &str) -> bool {
    matches!(
        w,
        "i" | "am"
            | "a"
            | "an"
            | "the"
            | "is"
            | "are"
            | "my"
            | "me"
            | "do"
            | "did"
            | "does"
            | "was"
            | "were"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "for"
            | "and"
            | "or"
            | "it"
            | "be"
            | "how"
            | "what"
            | "why"
            | "when"
            | "which"
            | "should"
            | "can"
            | "i'm"
            | "this"
            | "that"
    )
}

/// How much of what is typed `question` holds (0 to about 1.2): each typed
/// word found among its words, the last as a beginning (it is still being
/// typed), the slight ones counting less; more for beginning as typed.
/// 0 without a single word that says something.
fn word_match(typed: &[String], typed_raw: &str, question: &str) -> f32 {
    let q = words(question);
    let (mut got, mut total, mut telling) = (0.0f32, 0.0f32, false);
    for (i, t) in typed.iter().enumerate() {
        let last = i + 1 == typed.len();
        let weight = if slight(t) { 0.35 } else { 1.0 };
        total += weight;
        // (a word's beginning: still being typed, or another ending: focus/focused)
        let stem = t.chars().count() >= 5;
        let hit = q.iter().any(|w| {
            w == t
                || (last && w.starts_with(t.as_str()))
                || (stem && w.starts_with(&t[..t.char_indices().last().map_or(0, |(i, _)| i)]))
        });
        if hit {
            got += weight;
            telling |= !slight(t);
        }
    }
    if total == 0.0 || !telling {
        return 0.0;
    }
    let begins = question.to_lowercase().starts_with(&typed_raw.trim().to_lowercase());
    got / total + if begins { 0.2 } else { 0.0 }
}

/// The quick tier: questions with the words typed; nothing typed, the most
/// asked, then ideas to start with.
pub(crate) fn quick(draft: &str, candidates: &[Candidate], k: usize) -> Vec<Offered> {
    if draft.trim().chars().count() < 3 {
        // The most asked, then a starter of each kind (in their order).
        let starter = |c: &Candidate| STARTERS.iter().position(|s| *s == c.text);
        let scored = candidates
            .iter()
            .filter_map(|c| match (c.source, starter(c)) {
                ("history", _) => Some((c, 0.0, 2.0 + asked_boost(c.times))),
                (_, Some(i)) => Some((c, 0.0, 1.0 - i as f32 * 0.01)),
                _ => None,
            })
            .collect();
        return offer(scored, k, 1.0);
    }
    let typed = words(draft);
    let low = draft.trim().to_lowercase();
    let scored = candidates
        .iter()
        .filter(|c| c.text.to_lowercase() != low)
        .filter_map(|c| {
            let m = word_match(&typed, draft, &c.text);
            (m > 0.0).then(|| (c, m, m + 0.05 * asked_boost(c.times)))
        })
        .collect();
    offer(scored, k, QUICK_TEMPERATURE)
}

/// The meaning tier: the questions nearest `query` (the draft's vector).
pub(crate) fn by_meaning(
    draft: &str,
    query: &[f32],
    candidates: &[Candidate],
    known: &HashMap<String, Vec<f32>>,
    k: usize,
) -> Vec<Offered> {
    let low = draft.trim().to_lowercase();
    let near: Vec<(&Candidate, f32)> = candidates
        .iter()
        .filter(|c| c.text.to_lowercase() != low)
        .filter_map(|c| Some((c, cosine(query, known.get(&c.text)?))))
        .collect();
    let mut all: Vec<f32> = near.iter().map(|n| n.1).collect();
    all.sort_by(f32::total_cmp);
    let median = all.get(all.len() / 2).copied().unwrap_or(1.0);
    let cutoff = (median + ABOVE_MEDIAN).clamp(LEAST_SIMILAR_EVER, LEAST_SIMILAR);
    let scored = near
        .into_iter()
        .filter(|(_, n)| *n >= cutoff)
        .map(|(c, n)| (c, n, n + 0.015 * asked_boost(c.times)))
        .collect();
    offer(scored, k, MEANING_TEMPERATURE)
}

/// The list once the meaning is in: what was found by meaning, and what the
/// words found and it did not, in one order with likelihoods over the whole
/// (a word match weighing as a question about the cut-off, more the more of
/// the words it holds).
pub(crate) fn merged(by_meaning: &[Offered], by_words: &[Offered], k: usize) -> Vec<Offered> {
    let mut out: Vec<(Offered, f32)> = by_meaning
        .iter()
        .map(|o| (o.clone(), o.score + 0.015 * asked_boost(o.times)))
        .collect();
    for w in by_words {
        if !out.iter().any(|(o, _)| o.text == w.text) {
            let weight = LEAST_SIMILAR_EVER - 0.02 + 0.04 * w.score.min(1.2);
            out.push((w.clone(), weight));
        }
    }
    // One order for both: by weight, as `likely` says.
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(k);
    let likely = likelihoods(&out.iter().map(|o| o.1).collect::<Vec<_>>(), MEANING_TEMPERATURE);
    out.into_iter()
        .zip(likely)
        .map(|((o, _), likely)| Offered { likely, ..o })
        .collect()
}

/// Every question there is to offer, the user's own first (kept 15 s: read
/// on each keystroke).
async fn candidates(state: &AppState) -> Arc<Vec<Candidate>> {
    use std::sync::atomic::{AtomicBool, Ordering};
    type Cached = Option<(Instant, Arc<Vec<Candidate>>)>;
    static CACHE: Mutex<Cached> = Mutex::new(None);
    static REFRESHING: AtomicBool = AtomicBool::new(false);
    if let Some((at, c)) = CACHE.lock().ok().and_then(|g| g.clone()) {
        // Old ones still answer at once; fresh ones are read meanwhile.
        if at.elapsed() > Duration::from_secs(15) && !REFRESHING.swap(true, Ordering::SeqCst) {
            let state = state.clone();
            tokio::spawn(async move {
                let fresh = read_candidates(&state).await;
                if let Ok(mut g) = CACHE.lock() {
                    *g = Some((Instant::now(), fresh));
                }
                REFRESHING.store(false, Ordering::SeqCst);
            });
        }
        return c;
    }
    let c = read_candidates(state).await;
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), c.clone()));
    }
    c
}

async fn read_candidates(state: &AppState) -> Arc<Vec<Candidate>> {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let asked = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.question_counts(400))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let index = super::suggest::questions(state).await;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut add = |text: &str, source: &'static str, times: u32| {
        let text = text.trim();
        if !text.is_empty() && seen.insert(text.to_lowercase()) {
            out.push(Candidate {
                text: text.to_string(),
                source,
                times,
            });
        }
    };
    for (q, n) in &asked {
        add(q, "history", *n);
    }
    for (q, w) in index.items() {
        add(q, if w >= 2 { "bank" } else { "generated" }, 0);
    }
    for q in IDEAS {
        add(q, "idea", 0);
    }
    out.truncate(MOST_CANDIDATES);
    Arc::new(out)
}

/// Where the questions' vectors are kept between runs, so a start embeds
/// only questions new since (the ideas and the bank come seeded).
fn seed_path(state: &AppState) -> std::path::PathBuf {
    let dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    dir.join("cache").join("related-vectors.bin")
}

/// The seed file: a header naming the model (vectors of another model are
/// not used), then each question's text and vector, little-endian.
const SEED_MAGIC: &[u8] = b"skill-related-vectors 1\n";

fn encode_seed(map: &HashMap<String, Vec<f32>>) -> Vec<u8> {
    let mut out = SEED_MAGIC.to_vec();
    out.extend((MODEL.len() as u32).to_le_bytes());
    out.extend(MODEL.as_bytes());
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    for k in keys {
        let v = &map[k];
        out.extend((k.len() as u32).to_le_bytes());
        out.extend(k.as_bytes());
        out.extend((v.len() as u32).to_le_bytes());
        for x in v {
            out.extend(x.to_le_bytes());
        }
    }
    out
}

/// The vectors in a seed file's bytes; empty for another model's, or for
/// anything malformed.
fn decode_seed(b: &[u8]) -> HashMap<String, Vec<f32>> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        if b.len() < n {
            return None;
        }
        let (head, rest) = b.split_at(n);
        *b = rest;
        Some(head)
    }
    fn u32_of(b: &mut &[u8]) -> Option<usize> {
        take(b, 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize)
    }
    let mut out = HashMap::new();
    let mut b = b;
    let read = (|| -> Option<()> {
        (take(&mut b, SEED_MAGIC.len())? == SEED_MAGIC).then_some(())?;
        let n = u32_of(&mut b)?;
        (take(&mut b, n)? == MODEL.as_bytes()).then_some(())?;
        while !b.is_empty() {
            let n = u32_of(&mut b)?;
            let text = String::from_utf8(take(&mut b, n)?.to_vec()).ok()?;
            let dim = u32_of(&mut b)?;
            if dim > 8192 {
                return None;
            }
            let raw = take(&mut b, dim * 4)?;
            let v = raw
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            out.insert(text, v);
        }
        Some(())
    })();
    if read.is_none() {
        out.clear();
    }
    out
}

/// The seeded vectors into memory (once, at start).
fn load_seed(path: &std::path::Path) {
    let seeded = std::fs::read(path).map(|b| decode_seed(&b)).unwrap_or_default();
    if let Ok(mut known) = vectors().lock() {
        for (k, v) in seeded {
            known.entry(k).or_insert(v);
        }
    }
}

fn save_seed(path: &std::path::Path) {
    let Ok(bytes) = vectors().lock().map(|known| encode_seed(&known)) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // (written whole beside it, then moved over: never half a file)
    let tmp = path.with_extension("bin.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Questions not embedded yet are embedded here, off any keystroke: in one
/// batch when there are many (the first time), else one at a time (the same
/// shape as a keystroke's, so the graph is not compiled again); then kept in
/// the seed file. One fill at a time.
fn fill_vectors(emb: &SharedTextEmbedder, candidates: &[Candidate], seed: &std::path::Path) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static FILLING: AtomicBool = AtomicBool::new(false);
    if FILLING.swap(true, Ordering::SeqCst) {
        return;
    }
    let missing: Vec<String> = match vectors().lock() {
        Ok(known) => candidates
            .iter()
            .filter(|c| !known.contains_key(&c.text))
            .map(|c| c.text.clone())
            .collect(),
        Err(_) => vec![],
    };
    let made: Vec<(String, Vec<f32>)> = if missing.len() > 16 {
        let refs = missing.iter().map(String::as_str).collect();
        emb.embed_batch(refs)
            .map(|v| missing.into_iter().zip(v).collect())
            .unwrap_or_default()
    } else {
        missing
            .into_iter()
            .filter_map(|q| emb.embed(&q).map(|v| (q, v)))
            .collect()
    };
    let new = !made.is_empty();
    if let Ok(mut known) = vectors().lock() {
        known.extend(made);
    }
    if new {
        save_seed(seed);
    }
    FILLING.store(false, Ordering::SeqCst);
}

/// Loads the model and embeds the questions a few seconds after the engine
/// starts, so the first keystroke finds them ready. Only when the model is on
/// disk already: it is not downloaded unasked (the first keystroke does).
pub(crate) fn prewarm(state: AppState) {
    let cached = skill_data::util::hf_cache_root()
        .join(format!("models--{}", MODEL.replace('/', "--")))
        .is_dir();
    if !cached {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let candidates = candidates(&state).await;
        let _ = tokio::task::spawn_blocking(move || {
            let emb = embedder(&state);
            // The seeded vectors first: only questions new since are embedded.
            let seed = seed_path(&state);
            load_seed(&seed);
            fill_vectors(emb, &candidates, &seed);
            // (and the keystroke's own shape compiled, once)
            let _ = emb.embed("warm");
        })
        .await;
    });
}

/// The meaning tier for `draft`, or `None` while the model loads (started
/// then). Questions new since the last fill are embedded after it.
async fn meaning_tier(
    state: &AppState,
    draft: &str,
    candidates: Arc<Vec<Candidate>>,
    k: usize,
) -> Option<Vec<Offered>> {
    let emb = embedder(state);
    if !emb.is_loaded() {
        emb.warm_in_background();
        return None;
    }
    let (state, typed) = (state.clone(), draft.to_string());
    tokio::task::spawn_blocking(move || {
        let emb = embedder(&state);
        let query = emb.embed(typed.trim());
        let found = query.map(|q| {
            let known = vectors().lock().map(|k| k.clone()).unwrap_or_default();
            by_meaning(&typed, &q, &candidates, &known, k)
        });
        if candidates.len() > vectors().lock().map(|k| k.len()).unwrap_or(0) {
            std::thread::spawn(move || fill_vectors(embedder(&state), &candidates, &seed_path(&state)));
        }
        Some(found.unwrap_or_default())
    })
    .await
    .ok()
    .flatten()
}

fn event(kind: &str, draft: &str, list: &[Offered]) -> serde_json::Value {
    let list: Vec<serde_json::Value> = list.iter().map(Offered::json).collect();
    serde_json::json!({ "kind": kind, "draft": draft, "suggestions": list, "model": MODEL })
}

/// The dropdown's questions as they come: `quick` at once, then `meaning`
/// (or `warming`); the stream ends after the last.
pub(crate) async fn suggest_related_stream(
    State(state): State<AppState>,
    Json(req): Json<RelatedRequest>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Event>(4);
    let k = req.k.unwrap_or(6).clamp(1, 12);
    tokio::spawn(async move {
        let draft = req.draft;
        let send = |v: serde_json::Value| Event::default().data(v.to_string());
        let candidates = candidates(&state).await;
        let by_words = quick(&draft, &candidates, k);
        if tx.send(send(event("quick", &draft, &by_words))).await.is_err() {
            return;
        }
        if draft.trim().chars().count() < 3 {
            return;
        }
        let next = match meaning_tier(&state, &draft, candidates, k).await {
            Some(found) => event("meaning", &draft, &merged(&found, &by_words, k)),
            None => event("warming", &draft, &[]),
        };
        let _ = tx.send(send(next)).await;
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx).map(Ok);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

/// The same, answered once: by meaning, else (the model loading) the quick
/// tier.
pub(crate) async fn suggest_related_impl(
    State(state): State<AppState>,
    Json(req): Json<RelatedRequest>,
) -> Json<serde_json::Value> {
    let k = req.k.unwrap_or(6).clamp(1, 12);
    let candidates = candidates(&state).await;
    let draft = req.draft;
    if draft.trim().chars().count() < 3 {
        return Json(event("quick", &draft, &quick(&draft, &candidates, k)));
    }
    let by_words = quick(&draft, &candidates, k);
    match meaning_tier(&state, &draft, candidates.clone(), k).await {
        Some(found) => Json(event("meaning", &draft, &merged(&found, &by_words, k))),
        None => {
            let mut v = event("quick", &draft, &quick(&draft, &candidates, k));
            v["warming"] = true.into();
            Json(v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(text: &str, source: &'static str, times: u32) -> Candidate {
        Candidate {
            text: text.into(),
            source,
            times,
        }
    }

    #[test]
    fn quick_finds_the_words_typed_and_offers_the_most_asked_before_anything() {
        let all = vec![
            c("Why can't I focus today?", "history", 5),
            c("How focused am I right now?", "bank", 0),
            c("How did I sleep last night?", "idea", 0),
            c("Give me a breathing exercise.", "idea", 0),
        ];
        // The last word is still being typed: its beginning is enough.
        let got = quick("am I foc", &all, 5);
        let texts: Vec<&str> = got.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(
            texts,
            ["How focused am I right now?", "Why can't I focus today?"],
            "{got:?}"
        );
        assert!((got.iter().map(|o| o.likely).sum::<f32>() - 1.0).abs() < 1e-4);
        assert!(got[0].likely > got[1].likely);
        // Slight words alone find nothing.
        assert!(quick("how is the", &all, 5).is_empty());
        // Nothing typed: the most asked first, then a starter of each kind.
        let mut all = all;
        all.push(c("Summarize my day.", "idea", 0));
        let first = quick("", &all, 3);
        assert_eq!(first[0].text, "Why can't I focus today?");
        assert_eq!(first[0].times, 5);
        // (in STARTERS' order: how focused, then sleep)
        assert_eq!(first[1].text, "How focused am I right now?");
        assert_eq!(first[2].text, "How did I sleep last night?");
    }

    #[test]
    fn by_meaning_nearest_first_asked_ones_nudged_never_the_draft() {
        let all = vec![
            c("How focused am I right now?", "bank", 0),
            c("How focused was I today?", "history", 3),
            c("Did I sleep enough?", "idea", 0),
            c("am i focused", "idea", 0),
        ];
        let known: HashMap<String, Vec<f32>> = [
            ("How focused am I right now?", vec![1.0, 0.0]),
            ("How focused was I today?", vec![0.99, 0.05]),
            ("Did I sleep enough?", vec![0.0, 1.0]),
            ("am i focused", vec![1.0, 0.0]),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let got = by_meaning("Am I focused", &[1.0, 0.0], &all, &known, 5);
        let texts: Vec<&str> = got.iter().map(|o| o.text.as_str()).collect();
        // (asked three times: just ahead of a question a hair nearer)
        assert_eq!(
            texts,
            ["How focused was I today?", "How focused am I right now?"],
            "{got:?}"
        );
        assert_eq!(got[0].times, 3);
        assert!(
            got[0].score < got[1].score,
            "its own closeness is reported, not the boost"
        );
    }

    #[test]
    fn meaning_and_word_matches_in_one_order() {
        let o = |t: &str, score: f32| Offered {
            text: t.into(),
            source: "idea",
            times: 0,
            score,
            likely: 0.0,
        };
        // A close meaning above a word match; a weak one below a full match.
        let by_words = [o("How focused am I?", 1.0), o("Am I in a flow state?", 0.5)];
        let got = merged(&[o("Am I in a flow state?", 0.80)], &by_words, 5);
        let texts: Vec<&str> = got.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Am I in a flow state?", "How focused am I?"],
            "once each, by weight"
        );
        assert!(got[0].likely > got[1].likely);
        let got = merged(&[o("Am I in a flow state?", 0.70)], &by_words, 5);
        assert_eq!(got[0].text, "How focused am I?", "{got:?}");
        assert!((got.iter().map(|o| o.likely).sum::<f32>() - 1.0).abs() < 1e-4);
        // Nothing by meaning: the words' list, as it was.
        assert_eq!(merged(&[], &by_words, 1).len(), 1);
    }

    #[test]
    fn the_seed_round_trips_and_refuses_another_models() {
        let map: HashMap<String, Vec<f32>> = [("a?".to_string(), vec![0.5, -1.0]), ("Ünïcode?".into(), vec![2.0, 3.0])]
            .into_iter()
            .collect();
        let bytes = encode_seed(&map);
        assert_eq!(decode_seed(&bytes), map);
        let other = String::from_utf8_lossy(&bytes)
            .replace(MODEL, "BAAI/bge-small-en-vX.X")
            .into_bytes();
        assert!(decode_seed(&other).is_empty(), "another model's vectors are not used");
        assert!(
            decode_seed(&bytes[..bytes.len() - 3]).is_empty(),
            "a cut file is nothing"
        );
        assert!(decode_seed(b"junk").is_empty());
    }

    #[test]
    fn likelihoods_sum_to_one_and_follow_the_scores() {
        let l = likelihoods(&[0.9, 0.85, 0.8], 0.02);
        assert!((l.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(l[0] > l[1] && l[1] > l[2]);
        assert!(likelihoods(&[], 0.02).is_empty());
    }

    #[test]
    fn the_ideas_are_questions_and_distinct() {
        let mut seen = std::collections::HashSet::new();
        for q in IDEAS {
            assert!(seen.insert(q.to_lowercase()), "twice: {q}");
            assert!(q.ends_with('?') || q.ends_with('.'), "{q}");
        }
        assert!(IDEAS.len() >= 220, "{}", IDEAS.len());
    }

    fn embedder_for_tests() -> SharedTextEmbedder {
        let e = SharedTextEmbedder::new();
        e.set_model_code(MODEL);
        e.set_rlx_max_seq(32);
        e.set_fixed_shape(true);
        if let Ok(d) = std::env::var("RELATED_DEVICE") {
            e.set_rlx_device(&d);
        }
        e
    }

    /// The real model over the bank and the ideas (needs it in the Hugging
    /// Face cache, or the network): run with `--ignored --nocapture`.
    #[test]
    #[ignore = "loads the embedding model"]
    fn finds_questions_by_meaning_quickly() {
        let emb = embedder_for_tests();
        // The same alone and in a padded batch; alike nearer than unlike
        // (MiniLM under rlx failed this: everything at 0.85).
        let alone = emb.embed("Did I sleep enough?").unwrap();
        let batched = emb
            .embed_batch(vec![
                "Did I sleep enough?",
                "Compare my focus today with yesterday, and this week with last.",
            ])
            .unwrap();
        assert!(cosine(&alone, &batched[0]) > 0.999);
        let pizza = cosine(&alone, &emb.embed("The pizza recipe needs more basil.").unwrap());
        let rest = cosine(&alone, &emb.embed("did I rest well").unwrap());
        assert!(rest > pizza + 0.2, "rest {rest} vs pizza {pizza}");

        let all: Vec<Candidate> = skill_suggest::text::BANK
            .iter()
            .map(|q| c(q, "bank", 0))
            .chain(IDEAS.iter().map(|q| c(q, "idea", 0)))
            .collect();
        let refs: Vec<&str> = all.iter().map(|c| c.text.as_str()).collect();
        let known: HashMap<String, Vec<f32>> = refs
            .iter()
            .map(|s| s.to_string())
            .zip(emb.embed_batch(refs.clone()).unwrap())
            .collect();
        for (draft, want) in [
            ("am I concentrating", "focus"),
            ("did I rest well", "sleep"),
            ("am I anxious", "anxi|stress"),
        ] {
            let q = emb.embed(draft).unwrap();
            let got = by_meaning(draft, &q, &all, &known, 4);
            let shown: Vec<(&str, f32)> = got
                .iter()
                .map(|o| (o.text.as_str(), (o.likely * 100.0).round()))
                .collect();
            eprintln!("{draft:?} → {shown:?}");
            assert!(
                got.first()
                    .is_some_and(|g| want.split('|').any(|w| g.text.to_lowercase().contains(w))),
                "{draft:?}: {got:?}"
            );
        }
        // Half-typed: by meaning only what stands out, the words' matches below.
        for draft in ["am I conc", "should I ta", "how was my sl", "which ap"] {
            let q = emb.embed(draft).unwrap();
            let got = merged(&by_meaning(draft, &q, &all, &known, 4), &quick(draft, &all, 4), 4);
            let shown: Vec<(&str, f32)> = got
                .iter()
                .map(|o| (o.text.as_str(), (o.likely * 100.0).round()))
                .collect();
            eprintln!("{draft:?} → {shown:?}");
        }
        // What a keystroke costs once warm: the draft growing a letter at a time.
        let draft = "should I take a break from this now";
        let (t0, mut worst) = (Instant::now(), Duration::ZERO);
        for n in 3..=draft.len() {
            let t = Instant::now();
            emb.embed(&draft[..n]).unwrap();
            worst = worst.max(t.elapsed());
        }
        let n = (draft.len() - 2) as u32;
        eprintln!("{n} keystrokes: mean {:?}, worst {worst:?}", t0.elapsed() / n);
    }
}

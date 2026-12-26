// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! Suggestions as one types: the Ask box's questions
//! (`POST /v1/llm/suggest-question`) and an editor's code
//! (`POST /v1/suggest/code`, kept current by `POST /v1/suggest/learn`).
//!
//! In tiers, the fastest first (see the `skill-suggest` crate):
//!
//! 0. **n-grams** over the user's own text — past questions and a bank; the
//!    workspace's code, per language, built in the background the first time
//!    a workspace asks. Under a millisecond.
//!    (`skill-suggest` also runs tiny GPTs trained with `rlx-tinystories`;
//!    measured on held-out text they made suggestions worse — 4% right for
//!    questions, 0% for code — so they are not used here. See its examples.)
//! 2. **Models in engines of their own** (quiet: not "the LLM" the app
//!    shows), downloaded and loaded in the background the first time they
//!    are wanted, and only when chosen: Gemma 3 270M for questions
//!    (`LlmConfig::suggest`), Qwen2.5-Coder-0.5B with fill-in-the-middle for
//!    code (the editor asks). The chat model last, for questions, if chosen.
//!
//! Called on every keystroke: a local answer comes at once; a model one
//! waits for a pause in typing and gives way to a newer request.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::{extract::State, Json};
use skill_suggest::code::CodeIndex;
use skill_suggest::text;

use crate::state::AppState;

#[derive(Debug, serde::Deserialize)]
pub(crate) struct SuggestRequest {
    #[serde(default)]
    draft: String,
}

/// Gemma 3 270M, for questions: tiny, and Q8 (at this size 4-bit costs too much).
pub(crate) const QUESTION_MODEL: &str = "gemma-3-270m-it-Q8_0.gguf";
/// Qwen2.5-Coder-0.5B, for code: fill-in-the-middle, Apache-2.0.
pub(crate) const CODE_MODEL: &str = "qwen2.5-coder-0.5b-instruct-q4_k_m.gguf";

pub(crate) async fn suggest_question_impl(
    State(state): State<AppState>,
    Json(req): Json<SuggestRequest>,
) -> Json<serde_json::Value> {
    let draft = req.draft;
    let answer = |completion: Option<String>, source: &str| {
        Json(serde_json::json!({ "draft": &draft, "completion": completion, "source": source }))
    };
    let typed = draft.trim_start();
    if typed.chars().count() < 2 || typed.contains('\n') || typed.trim_end().ends_with('?') {
        return answer(None, "");
    }

    // 0. Local: at once. The user's own questions count most, then the
    //    bank, then the generated ones.
    let questions = questions(&state).await;
    if let Some(rest) = questions.complete(typed) {
        return answer(Some(rest), "local");
    }

    // 2. A model, if chosen: after a pause in typing, the newest request only.
    #[cfg(feature = "llm")]
    {
        use skill_llm::config::SuggestMode;
        use std::sync::atomic::Ordering;
        let mode = state.llm_config.lock().map(|c| c.suggest).unwrap_or_default();
        if mode == SuggestMode::Local || typed.chars().count() < 3 {
            return answer(None, "");
        }
        let me = SUGGEST_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        if SUGGEST_SEQ.load(Ordering::SeqCst) != me {
            return answer(None, "");
        }
        let mut completion = None;
        let mut source = "";
        if let Some(tiny) = super::llm_engines::background(&state, QUESTION_MODEL, Some(1024)) {
            completion = question_from_model(&tiny, typed).await;
            source = "tiny";
        }
        if mode == SuggestMode::Full && completion.is_none() && SUGGEST_SEQ.load(Ordering::SeqCst) == me {
            if let Some(main) = state.llm_state_cell.lock().ok().and_then(|g| g.clone()) {
                completion = question_from_model(&main, typed).await;
                source = "model";
            }
        }
        if SUGGEST_SEQ.load(Ordering::SeqCst) != me || completion.is_none() {
            return answer(None, "");
        }
        return answer(completion, source);
    }
    #[cfg(not(feature = "llm"))]
    answer(None, "")
}

// ── Code ────────────────────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
pub(crate) struct CodeRequest {
    /// The workspace folder (its code is what the index learns from).
    root: PathBuf,
    /// The editor's language id (`rust`, `typescriptreact`, …).
    language: String,
    /// The text before the cursor (its last few thousand characters).
    before: String,
    /// The text after it.
    #[serde(default)]
    after: String,
    /// The code model may be used (downloaded the first time).
    #[serde(default)]
    model: bool,
    /// The file around the cursor (more of it than `before`/`after`), less
    /// the cursor's own line: its names are learned first, as they predict
    /// it best — and, the same while one line is typed, learned once.
    #[serde(default)]
    file: String,
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct LearnRequest {
    root: PathBuf,
    language: String,
    text: String,
}

/// A workspace's index: `None` while it is being built.
type Index = Arc<std::sync::RwLock<Option<CodeIndex>>>;

static INDEXES: Mutex<Vec<(PathBuf, Index)>> = Mutex::new(Vec::new());
/// Workspaces kept in memory (the oldest goes).
const MAX_INDEXES: usize = 6;

/// `root`'s index, being built in the background the first time.
fn index_for(root: &Path) -> Option<Index> {
    if !root.is_absolute() || !root.is_dir() {
        return None;
    }
    let mut all = INDEXES.lock().ok()?;
    if let Some(i) = all.iter().position(|(r, _)| r == root) {
        let entry = all.remove(i);
        let index = entry.1.clone();
        all.push(entry);
        return Some(index);
    }
    let index: Index = Arc::new(std::sync::RwLock::new(None));
    let (slot, path) = (index.clone(), root.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let t0 = std::time::Instant::now();
        let built = CodeIndex::build(&path);
        tracing::info!(
            root = %path.display(),
            files = built.files,
            mb = built.bytes as f64 / 1e6,
            secs = t0.elapsed().as_secs_f64(),
            "code suggestions: workspace indexed"
        );
        if let Ok(mut g) = slot.write() {
            *g = Some(built);
        }
    });
    all.push((root.to_path_buf(), index.clone()));
    if all.len() > MAX_INDEXES {
        all.remove(0);
    }
    Some(index)
}

pub(crate) async fn suggest_code_impl(
    State(state): State<AppState>,
    Json(req): Json<CodeRequest>,
) -> Json<serde_json::Value> {
    let answer = |completion: Option<String>, source: &str| {
        Json(serde_json::json!({ "completion": completion, "source": source }))
    };
    // The cursor at the end of a line, or with only closing marks after it.
    let rest_of_line = req.after.split('\n').next().unwrap_or("");
    if !rest_of_line.trim().chars().all(|c| ")]}>\"'`;,".contains(c)) {
        return answer(None, "");
    }

    // 0. The file's own names, then the workspace's n-grams (the file's
    //    alone while the workspace is still being indexed).
    let file = (!req.file.is_empty()).then(|| file_model(&req.file));
    let got = index_for(&req.root).and_then(|index| {
        let g = index.read().ok()?;
        match (g.as_ref(), file.as_deref()) {
            (Some(i), None) => i.complete(&req.language, &req.before),
            (Some(i), Some(f)) => i.complete_with(&req.language, &req.before, f),
            (None, Some(f)) => CodeIndex::default().complete_with(&req.language, &req.before, f),
            (None, None) => None,
        }
    });
    if let Some(c) = got {
        return answer(Some(c), "index");
    }

    // 2. The code model, when asked for: fill in the middle.
    #[cfg(feature = "llm")]
    if req.model {
        use std::sync::atomic::Ordering;
        let me = CODE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        if CODE_SEQ.load(Ordering::SeqCst) != me {
            return answer(None, "");
        }
        let Some(coder) = super::llm_engines::background(&state, CODE_MODEL, Some(4096)) else {
            return answer(None, "loading");
        };
        let before: String = req
            .before
            .chars()
            .rev()
            .take(3000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let after: String = req.after.chars().take(1000).collect();
        let prompt = format!("<|fim_prefix|>{before}<|fim_suffix|>{after}<|fim_middle|>");
        // Mid-line, the rest of the line only: a wrong block is worse than
        // none. On a blank line, a few lines.
        let mid_line = !req.before.rsplit('\n').next().unwrap_or("").trim().is_empty();
        let params = skill_llm::GenParams {
            max_tokens: 48,
            temperature: 0.0,
            thinking_budget: Some(0),
            stop: vec![
                if mid_line { "\n".into() } else { "\n\n".into() },
                "<|endoftext|>".into(),
                "<|fim_pad|>".into(),
                "<|file_sep|>".into(),
            ],
            ..Default::default()
        };
        let got = skill_llm::complete_text(&coder, prompt, params).await;
        if CODE_SEQ.load(Ordering::SeqCst) != me {
            return answer(None, "");
        }
        match got {
            Ok(text) => {
                let text = if mid_line {
                    text.lines().next().unwrap_or("")
                } else {
                    text.as_str()
                };
                let text = text
                    .lines()
                    .take(4)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim_end()
                    .to_string();
                return answer(Some(text).filter(|t| t.chars().any(char::is_alphanumeric)), "coder");
            }
            Err(e) => tracing::warn!("code model: {e:#}"),
        }
    }
    answer(None, "")
}

/// A saved file, learned at once (its workspace's index, if built).
pub(crate) async fn suggest_learn_impl(Json(req): Json<LearnRequest>) -> Json<serde_json::Value> {
    let learned = index_for(&req.root).is_some_and(|index| {
        index.write().ok().is_some_and(|mut g| match g.as_mut() {
            Some(i) if req.text.len() <= 512 * 1024 => {
                i.learn(&req.language, &req.text);
                true
            }
            _ => false,
        })
    });
    Json(serde_json::json!({ "ok": true, "learned": learned }))
}

// ── Local ───────────────────────────────────────────────────────────────────

/// The known questions, read into an index once: past questions (newest
/// first, weighing 4), the bank (2) and those generated for it
/// (`models/suggest/questions.txt`, 1; see `scripts/suggest/`), each once.
/// Kept, and read again in the background when it is older than a few
/// seconds — a keystroke never waits on the database.
pub(crate) async fn questions(state: &AppState) -> Arc<text::QuestionIndex> {
    use std::time::{Duration, Instant};
    type Cached = Option<(Instant, Arc<text::QuestionIndex>)>;
    static CACHE: Mutex<Cached> = Mutex::new(None);
    static REFRESHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let cached = CACHE.lock().ok().and_then(|g| g.clone());
    if let Some((at, index)) = cached {
        if at.elapsed() > Duration::from_secs(15) && !REFRESHING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let state = state.clone();
            tokio::spawn(async move {
                let fresh = Arc::new(read_questions(&state).await);
                if let Ok(mut g) = CACHE.lock() {
                    *g = Some((Instant::now(), fresh));
                }
                REFRESHING.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        }
        return index;
    }
    let index = Arc::new(read_questions(state).await);
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), index.clone()));
    }
    index
}

async fn read_questions(state: &AppState) -> text::QuestionIndex {
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let history = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.recent_questions("", 300))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let generated = std::fs::read_to_string(models_dir(state).join("questions.txt")).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut list = Vec::new();
    let sources = history
        .iter()
        .map(|q| (q.as_str(), 4))
        .chain(text::BANK.iter().map(|q| (*q, 2)))
        .chain(generated.lines().map(|q| (q.trim(), 1)));
    for (q, w) in sources {
        if !q.is_empty() && seen.insert(q.to_lowercase()) {
            list.push((q.to_string(), w));
        }
    }
    text::QuestionIndex::new(list)
}

/// The file being edited, learned, for the last few files (by their text's
/// hash): typing along one line asks again with the same rest of the file.
fn file_model(text: &str) -> Arc<skill_suggest::code::FileModel> {
    use std::hash::{Hash, Hasher};
    static MODELS: Mutex<Vec<(u64, Arc<skill_suggest::code::FileModel>)>> = Mutex::new(Vec::new());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    if let Some(m) = MODELS
        .lock()
        .ok()
        .and_then(|g| g.iter().find(|(k, _)| *k == key).map(|(_, m)| m.clone()))
    {
        return m;
    }
    let model = Arc::new(skill_suggest::code::FileModel::new(text));
    if let Ok(mut g) = MODELS.lock() {
        g.push((key, model.clone()));
        if g.len() > 4 {
            g.remove(0);
        }
    }
    model
}

/// Where the suggestion data lives: `<skill dir>/models/suggest/`.
fn models_dir(state: &AppState) -> PathBuf {
    let dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    dir.join("models").join("suggest")
}

// ── Models ──────────────────────────────────────────────────────────────────

/// The newest model suggestion asked for: an older one still waiting gives way.
#[cfg(feature = "llm")]
static SUGGEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "llm")]
static CODE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The rest of the question from a chat model, which writes the whole
/// question (so what was typed must start it: a reply that wanders off is
/// dropped, and spacing is never guessed).
#[cfg(feature = "llm")]
async fn question_from_model(srv: &Arc<skill_llm::LlmServerState>, typed: &str) -> Option<String> {
    // Each turn says the task (asked bare, a small model answers instead),
    // and only examples: a small model follows them better than rules, and
    // Gemma's engine is sized at 128 tokens by rlx, the reply included.
    let ask = |q: &str| serde_json::json!({ "role": "user", "content": format!("Finish this question: {q}") });
    let say = |q: &str| serde_json::json!({ "role": "assistant", "content": q });
    let messages = vec![
        ask("How focused"),
        say("How focused was I this morning?"),
        ask("Is it normal to"),
        say("Is it normal to feel tired after lunch?"),
        ask("When do I focus b"),
        say("When do I focus best during the day?"),
        ask(typed),
    ];
    let params = skill_llm::GenParams {
        max_tokens: 32,
        temperature: 0.2,
        thinking_budget: Some(0),
        stop: vec!["\n".into()],
        ..Default::default()
    };
    let turn = match skill_llm::run_chat_with_client_tools(srv, messages, params, Vec::new(), |_| {}).await {
        Ok(turn) => turn,
        Err(e) => {
            tracing::warn!("suggestion model: {e:#}");
            return None;
        }
    };
    tracing::debug!(typed, raw = %turn.content, "suggestion model replied");
    Some(text::rest_of(typed, &turn.content)).filter(|s| !s.is_empty())
}

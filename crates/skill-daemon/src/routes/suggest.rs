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
//! 1. **Tiny GPTs** trained with `rlx-tinystories` (`scripts/suggest/`),
//!    run in pure Rust on the CPU, if their checkpoints are in
//!    `<skill dir>/models/suggest/` (`questions.rlxts`, `code.rlxts`).
//!    Milliseconds.
//! 2. **Models in engines of their own** (quiet: not "the LLM" the app
//!    shows), downloaded and loaded in the background the first time they
//!    are wanted, and only when chosen: Gemma 3 270M for questions
//!    (`LlmConfig::suggest`), Qwen2.5-Coder-0.5B with fill-in-the-middle for
//!    code (the editor asks). The chat model last, for questions, if chosen.
//!
//! Called on every keystroke: a local answer comes at once; a model one
//! waits for a pause in typing and gives way to a newer request.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::{extract::State, Json};
use skill_suggest::code::CodeIndex;
use skill_suggest::gpt::TinyGpt;
use skill_suggest::text;

use crate::state::AppState;

#[derive(Debug, serde::Deserialize)]
pub(crate) struct SuggestRequest {
    #[serde(default)]
    draft: String,
}

/// Gemma 3 270M, for questions: tiny, and Q8 (at this size 4-bit costs too much).
#[cfg(feature = "llm")]
const QUESTION_MODEL: &str = "gemma-3-270m-it-Q8_0.gguf";
/// Qwen2.5-Coder-0.5B, for code: fill-in-the-middle, Apache-2.0.
#[cfg(feature = "llm")]
const CODE_MODEL: &str = "qwen2.5-coder-0.5b-instruct-q4_k_m.gguf";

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

    // 0. Local: at once.
    let corpus = corpus(&state).await;
    if let Some(rest) = text::complete(typed, &corpus) {
        return answer(Some(rest), "local");
    }

    // 1. The tiny question GPT, if trained — kept only if every word it
    //    writes is one the questions use (a model this small invents some).
    if let Some(gpt) = tiny_gpt(&state, "questions.rlxts") {
        let prompt = format!("\n{typed}");
        let rest = tokio::task::spawn_blocking(move || gpt.continue_text(&prompt, 24, |t| t.contains(['\n', '?'])))
            .await
            .unwrap_or_default();
        let rest = rest.split('\n').next().unwrap_or("");
        let rest = match rest.find('?') {
            Some(q) => &rest[..=q],
            None => "",
        };
        if rest.chars().any(char::is_alphanumeric) && text::words_known(typed, rest, &corpus) {
            return answer(Some(rest.to_string()), "gpt");
        }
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
        if let Some(tiny) = quiet_engine(&state, QUESTION_MODEL, 1024) {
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
    /// The file, for the model's header line.
    #[serde(default)]
    path: String,
    /// The text before the cursor (its last few thousand characters).
    before: String,
    /// The text after it.
    #[serde(default)]
    after: String,
    /// The code model may be used (downloaded the first time).
    #[serde(default)]
    model: bool,
    /// The file around the cursor (more of it than `before`/`after`): its
    /// own names are learned first, as they predict it best.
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

    // 0. The workspace's n-grams.
    if let Some(index) = index_for(&req.root) {
        let got = index.read().ok().and_then(|g| {
            g.as_ref().and_then(|i| {
                if req.file.is_empty() {
                    i.complete(&req.language, &req.before)
                } else {
                    i.complete_with_file(&req.language, &req.before, &req.file)
                }
            })
        });
        if let Some(c) = got {
            return answer(Some(c), "index");
        }
    }

    // 1. The tiny code GPT, if trained: it reads the code as its corpus
    //    lays it out (a `// lang: file` header, then the file).
    if let Some(gpt) = tiny_gpt(&state, "code.rlxts") {
        let lang = skill_suggest::code::normalize_language(&req.language).to_string();
        let mark = if matches!(lang.as_str(), "python" | "ruby" | "shellscript") {
            "#"
        } else {
            "//"
        };
        let name = Path::new(&req.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tail: String = req
            .before
            .chars()
            .rev()
            .take(1500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let prompt = format!("{mark} {lang}: {name}\n{tail}");
        let rest = tokio::task::spawn_blocking(move || gpt.continue_text(&prompt, 24, |t| t.contains('\n')))
            .await
            .unwrap_or_default();
        let rest = rest.split('\n').next().unwrap_or("").trim_end().to_string();
        if rest.chars().any(char::is_alphanumeric) && !rest_of_line.trim().starts_with(rest.trim()) {
            return answer(Some(rest), "gpt");
        }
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
        let Some(coder) = quiet_engine(&state, CODE_MODEL, 4096) else {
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

/// Past questions (newest first) then the bank, re-read every few seconds.
async fn corpus(state: &AppState) -> Arc<Vec<String>> {
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Arc<Vec<String>>)>> = Mutex::new(None);
    if let Some((at, list)) = CACHE.lock().ok().and_then(|g| g.clone()) {
        if at.elapsed() < Duration::from_secs(15) {
            return list;
        }
    }
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let history = tokio::task::spawn_blocking(move || {
        skill_llm::chat_store::ChatStore::open(&skill_dir)
            .map(|mut store| store.recent_questions("", 300))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let mut list = history;
    // The bank, then the questions the tiny question model was trained on
    // (`models/suggest/questions.txt`, beside it), if there.
    let trained = std::fs::read_to_string(models_dir(state).join("questions.txt")).unwrap_or_default();
    let mut seen: std::collections::HashSet<String> = list.iter().map(|q| q.to_lowercase()).collect();
    for q in text::BANK.iter().copied().chain(trained.lines().map(str::trim)) {
        if !q.is_empty() && seen.insert(q.to_lowercase()) {
            list.push(q.to_string());
        }
    }
    let list = Arc::new(list);
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), list.clone()));
    }
    list
}

/// Where the suggestion models live: `<skill dir>/models/suggest/`.
fn models_dir(state: &AppState) -> PathBuf {
    let dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    dir.join("models").join("suggest")
}

/// A tiny GPT from `<skill dir>/models/suggest/NAME`, loaded once (again
/// when the file changes); `None` when there is none.
fn tiny_gpt(state: &AppState, name: &str) -> Option<Arc<TinyGpt>> {
    type Loaded = HashMap<String, (std::time::SystemTime, Option<Arc<TinyGpt>>)>;
    static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);
    let path = models_dir(state).join(name);
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    let mut g = LOADED.lock().ok()?;
    let map = g.get_or_insert_with(HashMap::new);
    if let Some((at, gpt)) = map.get(name) {
        if *at == modified {
            return gpt.clone();
        }
    }
    let gpt = match TinyGpt::load(&path) {
        Ok(m) => Some(Arc::new(m)),
        Err(e) => {
            tracing::warn!("suggestion model {name}: {e}");
            None
        }
    };
    map.insert(name.to_string(), (modified, gpt.clone()));
    gpt
}

// ── Models ──────────────────────────────────────────────────────────────────

/// The newest model suggestion asked for: an older one still waiting gives way.
#[cfg(feature = "llm")]
static SUGGEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "llm")]
static CODE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "llm")]
enum Engine {
    /// Downloading or loading, in the background.
    Busy,
    Ready(Arc<skill_llm::LlmServerState>),
    /// It did not work: tried again after a while.
    Failed(std::time::Instant),
}

#[cfg(feature = "llm")]
static ENGINES: Mutex<Vec<(&'static str, Engine)>> = Mutex::new(Vec::new());

/// The quiet engine for `model` if it is ready; else it is fetched and
/// loaded in the background (once) and `None` for now.
#[cfg(feature = "llm")]
fn quiet_engine(state: &AppState, model: &'static str, ctx: u32) -> Option<Arc<skill_llm::LlmServerState>> {
    let mut all = ENGINES.lock().ok()?;
    match all.iter().find(|(m, _)| *m == model).map(|(_, e)| e) {
        Some(Engine::Ready(srv)) => return Some(srv.clone()),
        Some(Engine::Busy) => return None,
        Some(Engine::Failed(at)) if at.elapsed() < std::time::Duration::from_secs(600) => return None,
        _ => {}
    }
    all.retain(|(m, _)| *m != model);
    all.push((model, Engine::Busy));
    let state = state.clone();
    tokio::spawn(async move {
        let next = match prepare_engine(&state, model, ctx).await {
            Ok(srv) => Engine::Ready(srv),
            Err(why) => {
                tracing::warn!("suggestion model {model} unavailable: {why}");
                Engine::Failed(std::time::Instant::now())
            }
        };
        if let Ok(mut all) = ENGINES.lock() {
            all.retain(|(m, _)| *m != model);
            all.push((model, next));
        }
    });
    None
}

/// Download (if need be) and load `model`, in an engine of its own.
#[cfg(feature = "llm")]
async fn prepare_engine(state: &AppState, model: &str, ctx: u32) -> Result<Arc<skill_llm::LlmServerState>, String> {
    use skill_llm::catalog::DownloadState;
    let downloaded = || {
        state.llm_catalog.lock().ok().is_some_and(|c| {
            c.entries.iter().any(|e| {
                e.filename == model
                    && matches!(e.state, DownloadState::Downloaded)
                    && e.local_path.as_deref().is_some_and(Path::exists)
            })
        })
    };
    if !downloaded() {
        let req = Json(skill_daemon_common::LlmFilenameRequest { filename: model.into() });
        let _ = super::settings_llm_runtime::llm_download_start_impl(State(state.clone()), req).await;
        let started = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let running = state.llm_downloads.contains_key(model);
            if !running && downloaded() {
                break;
            }
            let failed = state.llm_catalog.lock().ok().is_some_and(|c| {
                c.entries
                    .iter()
                    .any(|e| e.filename == model && matches!(e.state, DownloadState::Failed | DownloadState::Cancelled))
            });
            if (!running && failed) || started.elapsed() > std::time::Duration::from_secs(1800) {
                return Err("the download did not finish".into());
            }
        }
    }
    // Gemma's tokenizer, which its GGUF repo leaves out (~33 MB, once).
    if model.starts_with("gemma") {
        let snapshots = skill_data::util::hf_model_dir(skill_llm::GEMMA_TOKENIZER_REPO).join("snapshots");
        let have = std::fs::read_dir(&snapshots)
            .map(|d| {
                d.filter_map(Result::ok)
                    .any(|e| e.path().join("tokenizer.json").is_file())
            })
            .unwrap_or(false);
        if !have {
            tokio::task::spawn_blocking(|| {
                let progress = Arc::new(Mutex::new(skill_llm::catalog::DownloadProgress::default()));
                skill_llm::catalog::download_file(
                    skill_llm::GEMMA_TOKENIZER_REPO,
                    "tokenizer.json",
                    &progress,
                    33_000_000,
                )
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Gemma's tokenizer: {e:#}"))?;
        }
    }
    let mut cfg = state.llm_config.lock().map(|g| g.clone()).unwrap_or_default();
    cfg.enabled = true;
    cfg.model_path = None;
    cfg.ctx_size = Some(ctx);
    let mut cat = state.llm_catalog.lock().map(|g| g.clone()).unwrap_or_default();
    cat.active_model = model.into();
    cat.active_mmproj.clear();
    let skill_dir = state.skill_dir.lock().map(|g| g.clone()).unwrap_or_default();
    let log_buf = state.llm_log_buffer.clone();
    // Quiet: its status is not the app's LLM status.
    let quiet: Arc<dyn skill_llm::LlmEventEmitter> = Arc::new(Quiet);
    tokio::task::spawn_blocking(move || skill_llm::try_init(&cfg, &cat, quiet, log_buf, &skill_dir))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(feature = "llm")]
struct Quiet;

#[cfg(feature = "llm")]
impl skill_llm::LlmEventEmitter for Quiet {
    fn emit_event(&self, _event: &str, _payload: serde_json::Value) {}
}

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

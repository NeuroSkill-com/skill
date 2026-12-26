// SPDX-License-Identifier: GPL-3.0-only
//! Shared text embedder backed by `rlx-embed` (the RLX runtime).
//!
//! A single embedder instance is created lazily and shared across labels,
//! hooks, screenshot OCR, and screenshot search. This avoids loading the
//! model weights multiple times.

use anyhow::{anyhow, Result};
// Only the RLX encoder state carries a `config_path`.
#[cfg(feature = "text-embeddings-rlx")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};

enum LoadedTextEmbedder {
    #[cfg(feature = "text-embeddings-rlx")]
    Rlx(Box<RlxTextEmbedding>),
    /// Compiled without any embedding backend — every embed call returns None.
    /// Keeps the surface compilable so callers don't need to gate their use sites.
    #[allow(dead_code)]
    None,
}

/// Shared, cheaply-cloneable handle to the text embedder.
///
/// The model is loaded **lazily** on first use (not at daemon startup) so the
/// GPU isn't hammered during init.
#[derive(Clone)]
pub struct SharedTextEmbedder {
    inner: Arc<Mutex<Option<LoadedTextEmbedder>>>,
    init: Arc<Once>,
    /// Set once [`warm_in_background`](Self::warm_in_background) has started a load.
    warming: Arc<AtomicBool>,
    model_code: Arc<Mutex<String>>,
    rlx_device: Arc<Mutex<String>>,
    rlx_max_seq: Arc<Mutex<usize>>,
    /// Every input padded to `rlx_max_seq`: one compiled graph for all, for
    /// a caller embedding one short text after another (a recompile per new
    /// length cost ~200 ms a keystroke).
    fixed_shape: Arc<AtomicBool>,
}

impl Default for SharedTextEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedTextEmbedder {
    /// Create a new handle **without** loading the model yet.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(None)),
            init: Arc::new(Once::new()),
            warming: Arc::new(AtomicBool::new(false)),
            model_code: Arc::new(Mutex::new("nomic-ai/nomic-embed-text-v1.5".into())),
            rlx_device: Arc::new(Mutex::new(default_rlx_device())),
            rlx_max_seq: Arc::new(Mutex::new(512)),
            fixed_shape: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Pad every input to the max sequence length (see the field).
    pub fn set_fixed_shape(&self, on: bool) {
        self.fixed_shape.store(on, Ordering::Relaxed);
    }

    /// Create a handle that never loads the model (always returns `None`).
    /// Useful for unit tests that don't need real embeddings.
    pub fn new_noop() -> Self {
        let s = Self::new();
        s.init.call_once(|| {});
        s
    }

    /// Set the model code to use. Call [`reload`] after to apply.
    pub fn set_model_code(&self, code: &str) {
        if let Ok(mut guard) = self.model_code.lock() {
            *guard = code.to_string();
        }
    }

    /// Get the current model code.
    pub fn model_code(&self) -> String {
        self.model_code.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_rlx_device(&self, device: &str) {
        if let Ok(mut guard) = self.rlx_device.lock() {
            *guard = device.to_string();
        }
    }

    pub fn rlx_device(&self) -> String {
        self.rlx_device
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_rlx_device())
    }

    pub fn set_rlx_max_seq(&self, max_seq: usize) {
        if let Ok(mut guard) = self.rlx_max_seq.lock() {
            *guard = max_seq.max(1);
        }
    }

    pub fn rlx_max_seq(&self) -> usize {
        self.rlx_max_seq.lock().map(|g| *g).unwrap_or(512)
    }

    /// Reload the model (e.g. after changing model_code).
    /// Blocks while loading weights. Returns false for unknown model codes.
    pub fn reload(&self) -> bool {
        let code = self.model_code();
        let loaded = load_rlx_embedder(&code, &self.rlx_device(), self.rlx_max_seq());
        let ok = loaded.is_ok();
        match &loaded {
            Ok(_) => eprintln!("[text-embedder] {code} loaded via rlx"),
            Err(e) => eprintln!("[text-embedder] failed to load {code} via rlx: {e:#}"),
        }
        if let Ok(mut guard) = self.inner.lock() {
            *guard = loaded.ok();
        }
        ok
    }

    /// Whether the model has finished loading. Never starts a load.
    pub fn is_loaded(&self) -> bool {
        self.init.is_completed() && self.inner.lock().is_ok_and(|g| g.is_some())
    }

    /// Start loading the model on its own thread, once, and return at once.
    ///
    /// For callers on a latency path that can do without embeddings this
    /// time: the first `embed*` call otherwise loads the model inline, which
    /// held a chat turn for ~3.5 min (it ranked skills before answering).
    pub fn warm_in_background(&self) {
        if self.init.is_completed() || self.warming.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || me.ensure_loaded());
    }

    /// Ensure the model is loaded (called at most once).
    fn ensure_loaded(&self) {
        let inner = self.inner.clone();
        let model_code = self.model_code.clone();
        let rlx_device = self.rlx_device.clone();
        let rlx_max_seq = self.rlx_max_seq.clone();
        self.init.call_once(move || {
            let code = model_code.lock().map(|g| g.clone()).unwrap_or_default();
            let rlx_device = rlx_device
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| default_rlx_device());
            let rlx_max_seq = rlx_max_seq.lock().map(|g| *g).unwrap_or(512);
            let loaded = load_rlx_embedder(&code, &rlx_device, rlx_max_seq);
            match &loaded {
                Ok(_) => eprintln!("[text-embedder] {code} loaded via rlx"),
                Err(e) => eprintln!("[text-embedder] failed to load {code} via rlx: {e:#}"),
            }
            if let Ok(mut guard) = inner.lock() {
                *guard = loaded.ok();
            }
        });
    }

    /// Embed a single text string.  Returns `None` if the model is not loaded
    /// or embedding fails.
    pub fn embed(&self, text: &str) -> Option<Vec<f32>> {
        self.ensure_loaded();
        let mut guard = self.inner.lock().ok()?;
        let model = guard.as_mut()?;
        let mut vecs = embed_with_loaded(model, vec![text], self.fixed_shape.load(Ordering::Relaxed)).ok()?;
        if vecs.is_empty() {
            None
        } else {
            Some(vecs.remove(0))
        }
    }

    /// Embed multiple texts in a single batch.
    pub fn embed_batch(&self, texts: Vec<&str>) -> Option<Vec<Vec<f32>>> {
        self.ensure_loaded();
        let mut guard = self.inner.lock().ok()?;
        let model = guard.as_mut()?;
        embed_with_loaded(model, texts, self.fixed_shape.load(Ordering::Relaxed)).ok()
    }

    /// Whether the active model expects nomic task-instruction prefixes
    /// (`search_query:` / `search_document:`). nomic-embed-text-v1.5 is trained
    /// with these and produces materially better retrieval when they're used.
    pub fn needs_task_prefix(&self) -> bool {
        self.model_code().to_ascii_lowercase().contains("nomic")
    }

    fn with_prefix(&self, text: &str, task: &str) -> String {
        if self.needs_task_prefix() {
            format!("{task}: {text}")
        } else {
            text.to_string()
        }
    }

    /// Embed a search **query** (prepends `search_query:` for nomic models).
    /// Use this for the text the user is searching *with*.
    pub fn embed_query(&self, text: &str) -> Option<Vec<f32>> {
        if text.trim().is_empty() {
            return None;
        }
        self.embed(&self.with_prefix(text, "search_query"))
    }

    /// Embed an indexed **document** (prepends `search_document:` for nomic
    /// models). Use this for text being stored/indexed for later retrieval.
    pub fn embed_document(&self, text: &str) -> Option<Vec<f32>> {
        if text.trim().is_empty() {
            return None;
        }
        self.embed(&self.with_prefix(text, "search_document"))
    }

    /// Batch variant of [`embed_document`].
    pub fn embed_documents(&self, texts: Vec<&str>) -> Option<Vec<Vec<f32>>> {
        self.embed_batch_prefixed(texts, "search_document")
    }

    /// Batch variant of [`embed_query`].
    pub fn embed_queries(&self, texts: Vec<&str>) -> Option<Vec<Vec<f32>>> {
        self.embed_batch_prefixed(texts, "search_query")
    }

    fn embed_batch_prefixed(&self, texts: Vec<&str>, task: &str) -> Option<Vec<Vec<f32>>> {
        if self.needs_task_prefix() {
            let prefixed: Vec<String> = texts.iter().map(|t| format!("{task}: {t}")).collect();
            self.embed_batch(prefixed.iter().map(String::as_str).collect())
        } else {
            self.embed_batch(texts)
        }
    }
}

fn default_rlx_device() -> String {
    // Apple Silicon: Metal is the fastest backend for these models — benchmarked
    // ~1144 docs/s (nomic-text) vs MLX ~833 and CPU ~296. See bench_text_embeddings.
    if cfg!(target_os = "macos") {
        "metal".into()
    } else {
        "cpu".into()
    }
}

// `texts` is consumed only by the RLX match arm below.
#[cfg_attr(not(feature = "text-embeddings-rlx"), allow(unused_variables))]
fn embed_with_loaded(model: &mut LoadedTextEmbedder, texts: Vec<&str>, fixed: bool) -> Result<Vec<Vec<f32>>> {
    let _ = fixed;
    match model {
        #[cfg(feature = "text-embeddings-rlx")]
        LoadedTextEmbedder::Rlx(model) => {
            model.fixed_shape = fixed;
            model.embed(texts)
        }
        LoadedTextEmbedder::None => Err(anyhow!(
            "no text-embedding backend compiled in (enable text-embeddings-rlx)"
        )),
    }
}

#[cfg(not(feature = "text-embeddings-rlx"))]
fn load_rlx_embedder(_code: &str, _device: &str, _max_seq: usize) -> Result<LoadedTextEmbedder> {
    Err(anyhow!(
        "RLX text embeddings requested but this build lacks the text-embeddings-rlx feature"
    ))
}

#[cfg(feature = "text-embeddings-rlx")]
fn load_rlx_embedder(code: &str, device: &str, max_seq: usize) -> Result<LoadedTextEmbedder> {
    // Requested device first, then macOS Metal → wgpu → CPU (see skill_accel).
    // An unavailable choice (e.g. CUDA on a Mac) used to leave semantic search
    // without embeddings; now it just moves down the chain.
    let first = skill_accel::parse_device(device);
    let (emb, _) = skill_accel::load_with_fallback(&format!("text embeddings ({code})"), first, &[], |d| {
        RlxTextEmbedding::from_repo(code, d, max_seq)
    })?;
    Ok(LoadedTextEmbedder::Rlx(Box::new(emb)))
}

#[cfg(feature = "text-embeddings-rlx")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RlxArch {
    Bert,
    NomicBert,
}

#[cfg(feature = "text-embeddings-rlx")]
struct RlxTextEmbedding {
    tokenizer: tokenizers::Tokenizer,
    compiled: rlx::runtime::CompiledGraph,
    arch: RlxArch,
    hidden_size: usize,
    pooling: rlx_models::Pooling,
    compiled_bs: (usize, usize),
    config_path: PathBuf,
    weights_path: String,
    device: rlx::Device,
    max_seq: usize,
    /// Largest batch known to work on `device` (set after a too-big batch
    /// failed; `None` = no limit seen yet).
    max_batch: Option<usize>,
    /// Pad to `max_seq` (see `SharedTextEmbedder::fixed_shape`).
    fixed_shape: bool,
}

#[cfg(feature = "text-embeddings-rlx")]
impl RlxTextEmbedding {
    fn from_repo(repo_id: &str, device: rlx::Device, max_seq: usize) -> Result<Self> {
        // `from_env`, not `new`: `new` ignores HF_HOME, so with it set the
        // embedder fetched its own 522 MB copy outside the cache every other
        // model uses (and every fresh HOME fetched it again).
        let repo = hf_hub::api::sync::ApiBuilder::from_env()
            .with_progress(true)
            .build()?
            .model(repo_id.to_string());
        let config_path = repo.get("config.json")?;
        let tokenizer_path = repo.get("tokenizer.json")?;
        let weights_path = repo.get("model.safetensors")?;
        let tokenizer =
            tokenizers::Tokenizer::from_file(&tokenizer_path).map_err(|e| anyhow!("loading tokenizer.json: {e}"))?;
        let arch = detect_rlx_arch(&config_path)?;
        let pooling = default_pooling(repo_id);
        let weights_path = weights_path
            .to_str()
            .ok_or_else(|| anyhow!("non-utf8 weights path"))?
            .to_string();
        let (hidden_size, compiled) = compile_rlx_embedder(arch, &config_path, &weights_path, 1, 1, device)?;

        Ok(Self {
            tokenizer,
            compiled,
            arch,
            hidden_size,
            pooling,
            compiled_bs: (1, 1),
            config_path,
            weights_path,
            device,
            max_seq: max_seq.max(1),
            max_batch: None,
            fixed_shape: false,
        })
    }

    /// Embed `texts`, recovering from a backend that can't run the batch:
    /// a failed or panicking batch is split in half (graph memory grows with
    /// batch size — wgpu refuses work buffers over its 4 GiB cap, e.g. 12 GiB
    /// for a skill-ranking batch), and the limit is remembered; if even one
    /// text fails, move to the next device in the chain (macOS Metal → wgpu →
    /// CPU) and stay there.
    fn embed(&mut self, texts: Vec<&str>) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(cap) = self.max_batch {
            if texts.len() > cap {
                let mut out = Vec::with_capacity(texts.len());
                for chunk in texts.chunks(cap) {
                    out.extend(self.embed(chunk.to_vec())?);
                }
                return Ok(out);
            }
        }
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.embed_once(texts.clone())))
            .unwrap_or_else(|p| Err(anyhow!("embedder panicked: {}", panic_text(&p))));
        match attempt {
            Ok(v) => Ok(v),
            Err(e) if texts.len() > 1 => {
                let half = texts.len().div_ceil(2);
                eprintln!(
                    "[text-embedder] batch of {} failed on {} ({e:#}); retrying in batches of {half}",
                    texts.len(),
                    self.device.as_arg()
                );
                self.max_batch = Some(half);
                self.embed(texts)
            }
            Err(e) => {
                let Some(next) = skill_accel::next_after(self.device) else {
                    return Err(e.context("no device left to fall back to"));
                };
                eprintln!(
                    "[text-embedder] {} failed even for one text ({e:#}); moving to {}",
                    self.device.as_arg(),
                    next.as_arg()
                );
                self.device = next;
                self.compiled_bs = (0, 0);
                self.max_batch = None;
                self.embed(texts)
            }
        }
    }

    fn embed_once(&mut self, texts: Vec<&str>) -> Result<Vec<Vec<f32>>> {
        let mut ids_rows = Vec::with_capacity(texts.len());
        for text in texts {
            let enc = self
                .tokenizer
                .encode(text, true)
                .map_err(|e| anyhow!("tokenizing text: {e}"))?;
            let mut ids = enc.get_ids().iter().map(|&id| id as f32).collect::<Vec<_>>();
            ids.truncate(self.max_seq);
            if ids.is_empty() {
                ids.push(0.0);
            }
            ids_rows.push(ids);
        }

        let batch = ids_rows.len();
        let seq = if self.fixed_shape {
            self.max_seq
        } else {
            ids_rows.iter().map(Vec::len).max().unwrap_or(1).min(self.max_seq)
        };
        self.ensure_compiled(batch, seq)?;

        let mut input_ids = vec![0.0f32; batch * seq];
        let mut attention_mask = vec![0.0f32; batch * seq];
        let token_type_ids = vec![0.0f32; batch * seq];
        let mut position_ids = vec![0.0f32; batch * seq];
        let mut lengths = Vec::with_capacity(batch);

        for (row_idx, ids) in ids_rows.iter().enumerate() {
            let n = ids.len().min(seq);
            lengths.push(n);
            let base = row_idx * seq;
            input_ids[base..base + n].copy_from_slice(&ids[..n]);
            for i in 0..seq {
                position_ids[base + i] = i as f32;
            }
            for i in 0..n {
                attention_mask[base + i] = 1.0;
            }
        }

        let mut owned_inputs: Vec<(&str, &[f32])> = vec![
            ("input_ids", input_ids.as_slice()),
            ("attention_mask", attention_mask.as_slice()),
            ("token_type_ids", token_type_ids.as_slice()),
        ];
        if matches!(self.arch, RlxArch::Bert) {
            owned_inputs.push(("position_ids", position_ids.as_slice()));
        }

        let outputs = self.compiled.run(&owned_inputs);
        let hidden = outputs
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("RLX embedder returned no output"))?;
        let mut result = Vec::with_capacity(batch);
        #[allow(clippy::needless_range_loop)]
        for row in 0..batch {
            let mut pooled = match self.pooling {
                rlx_models::Pooling::Cls => {
                    let start = row * seq * self.hidden_size;
                    hidden[start..start + self.hidden_size].to_vec()
                }
                rlx_models::Pooling::Mean => {
                    let n = lengths[row].max(1);
                    let mut v = vec![0.0f32; self.hidden_size];
                    for pos in 0..n {
                        let start = (row * seq + pos) * self.hidden_size;
                        for d in 0..self.hidden_size {
                            v[d] += hidden[start + d];
                        }
                    }
                    for x in &mut v {
                        *x /= n as f32;
                    }
                    v
                }
            };
            l2_normalize(&mut pooled);
            result.push(pooled);
        }
        Ok(result)
    }

    fn ensure_compiled(&mut self, batch: usize, seq: usize) -> Result<()> {
        if self.compiled_bs == (batch, seq) {
            return Ok(());
        }
        let (hidden_size, compiled) = compile_rlx_embedder(
            self.arch,
            &self.config_path,
            &self.weights_path,
            batch,
            seq,
            self.device,
        )?;
        self.hidden_size = hidden_size;
        self.compiled = compiled;
        self.compiled_bs = (batch, seq);
        Ok(())
    }
}

#[cfg(feature = "text-embeddings-rlx")]
fn detect_rlx_arch(config_path: &std::path::Path) -> Result<RlxArch> {
    let data = std::fs::read_to_string(config_path)?;
    let json: serde_json::Value = serde_json::from_str(&data)?;
    if json.get("img_size").is_some() && json.get("patch_size").is_some() {
        return Err(anyhow!("RLX text embeddings do not support vision embedding configs"));
    }
    if json.get("rotary_emb_base").is_some() || json.get("rotary_emb_fraction").is_some() {
        Ok(RlxArch::NomicBert)
    } else {
        Ok(RlxArch::Bert)
    }
}

#[cfg(feature = "text-embeddings-rlx")]
fn compile_rlx_embedder(
    arch: RlxArch,
    config_path: &std::path::Path,
    weights_path: &str,
    batch: usize,
    seq: usize,
    device: rlx::Device,
) -> Result<(usize, rlx::runtime::CompiledGraph)> {
    let mut wm = rlx_models::WeightMap::from_file(weights_path)?;
    let (graph, params, hidden_size) = match arch {
        RlxArch::Bert => {
            let cfg = rlx_models::BertConfig::from_file(config_path)?;
            let hidden_size = cfg.hidden_size;
            let (graph, params) = rlx_models::build_bert_graph_sized(&cfg, &mut wm, batch, seq)?;
            (graph, params, hidden_size)
        }
        RlxArch::NomicBert => {
            let cfg = rlx_models::NomicBertConfig::from_file(config_path)?;
            let hidden_size = cfg.hidden_size;
            let (graph, params) = rlx_models::nomic::build_nomic_graph_sized(&cfg, &mut wm, batch, seq)?;
            (graph, params, hidden_size)
        }
    };
    let session = rlx::runtime::Session::new_with_precision(device, rlx::runtime::Precision::F16);
    let mut compiled = session.compile(graph);
    for (name, data) in &params {
        compiled.set_param(name, data);
    }
    Ok((hidden_size, compiled))
}

#[cfg(feature = "text-embeddings-rlx")]
fn default_pooling(repo_id: &str) -> rlx_models::Pooling {
    let lower = repo_id.to_ascii_lowercase();
    if lower.contains("bge") || lower.contains("nomic") {
        rlx_models::Pooling::Cls
    } else {
        rlx_models::Pooling::Mean
    }
}

#[cfg(feature = "text-embeddings-rlx")]
fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v {
            *x /= norm;
        }
    }
}

/// The text-embedding models a client can offer: `(code, dimensions,
/// description)`. Any sentence-embedding model on Hugging Face may load;
/// these are the ones the app lists (the Embeddings tab used to keep this
/// list in the page itself).
pub const KNOWN_TEXT_MODELS: &[(&str, u32, &str)] = &[
    (
        "nomic-ai/nomic-embed-text-v1.5",
        768,
        "Nomic Embed Text v1.5 — high-quality 768d, recommended",
    ),
    (
        "nomic-ai/nomic-embed-text-v1",
        768,
        "Nomic Embed Text v1 — previous generation 768d",
    ),
    ("BAAI/bge-small-en-v1.5", 384, "BGE Small EN v1.5 — fast, compact 384d"),
    ("BAAI/bge-base-en-v1.5", 768, "BGE Base EN v1.5 — balanced 768d"),
    (
        "BAAI/bge-large-en-v1.5",
        1024,
        "BGE Large EN v1.5 — highest quality 1024d",
    ),
    (
        "sentence-transformers/all-MiniLM-L6-v2",
        384,
        "All-MiniLM-L6-v2 — lightweight 384d, good for general use",
    ),
    (
        "sentence-transformers/all-MiniLM-L12-v2",
        384,
        "All-MiniLM-L12-v2 — deeper 384d variant",
    ),
    (
        "sentence-transformers/all-mpnet-base-v2",
        768,
        "MPNet Base v2 — strong 768d general-purpose",
    ),
    (
        "sentence-transformers/paraphrase-MiniLM-L12-v2",
        384,
        "Paraphrase MiniLM — 384d, good for semantic similarity",
    ),
    (
        "intfloat/multilingual-e5-small",
        384,
        "Multilingual E5 Small — 384d, 100+ languages",
    ),
    (
        "intfloat/multilingual-e5-base",
        768,
        "Multilingual E5 Base — 768d, 100+ languages",
    ),
    (
        "mixedbread-ai/mxbai-embed-large-v1",
        1024,
        "MxBAI Embed Large — top-tier 1024d",
    ),
    (
        "Alibaba-NLP/gte-base-en-v1.5",
        768,
        "GTE Base EN v1.5 — strong 768d from Alibaba",
    ),
    ("BAAI/bge-m3", 1024, "BGE-M3 — multilingual, multi-granularity 1024d"),
];

#[cfg(test)]
mod tests {
    #[cfg(all(feature = "text-embeddings-rlx", target_os = "macos"))]
    #[test]
    fn saved_device_choices_start_on_metal_on_a_mac() {
        // No MLX in the macOS build; "gpu" means best GPU (Metal) first.
        for saved in ["mlx", "gpu", "metal", "auto"] {
            assert_eq!(skill_accel::parse_device(saved), rlx::Device::Metal, "{saved}");
        }
        assert_eq!(skill_accel::parse_device("wgpu"), rlx::Device::Gpu);
    }

    use super::*;

    #[test]
    fn checking_or_warming_never_loads_inline() {
        // (a fresh handle: not loaded, and asking must not load it)
        let fresh = SharedTextEmbedder::new();
        assert!(!fresh.is_loaded());
        assert!(!fresh.init.is_completed());
        // (one that never loads: warming is a no-op, not a thread)
        let noop = SharedTextEmbedder::new_noop();
        noop.warm_in_background();
        assert!(!noop.is_loaded());
        assert!(!noop.warming.load(Ordering::Acquire));
    }

    #[test]
    fn nomic_models_get_task_prefixes() {
        let te = SharedTextEmbedder::new();
        te.set_model_code("nomic-ai/nomic-embed-text-v1.5");
        assert!(te.needs_task_prefix());
        assert_eq!(te.with_prefix("hello", "search_query"), "search_query: hello");
        assert_eq!(te.with_prefix("a doc", "search_document"), "search_document: a doc");
    }

    #[test]
    fn non_nomic_models_get_no_prefix() {
        let te = SharedTextEmbedder::new();
        te.set_model_code("BAAI/bge-small-en-v1.5");
        assert!(!te.needs_task_prefix());
        assert_eq!(te.with_prefix("hello", "search_query"), "hello");
    }
}

#[cfg(feature = "text-embeddings-rlx")]
fn panic_text(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>()
        .map(|s| s.lines().next().unwrap_or("").to_string())
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "unknown panic".into())
}

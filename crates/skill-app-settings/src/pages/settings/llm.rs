// SPDX-License-Identifier: GPL-3.0-only
//! Settings → LLM: the local LLM server (on or off, started, stopped, why it
//! did not start), the models (download, cancel, use, delete; the vision
//! projector for the one in use), inference settings, and the server's log.
//! A port of LlmTab.svelte with its server, model-picker, inference and log
//! sections. Hugging Face search, models found in other apps' caches,
//! multi-token prediction, and the ASR / TTS sections are still the Tauri
//! app's; so are the hardware-fit badges, whose daemon side does not answer
//! what the web page reads (see the changelog).

use crate::prelude::*;
use std::collections::HashMap;

use skill_daemon_common::{LlmDownloadItem, LlmDownloadState};
use threers::ui::view::{Tint, disclosure_group, pill, text_field};

use super::{Msg as SettingsMsg, TabData};
use crate::shell::Shell;
use crate::widgets::progress_el;

pub const CATALOG_PATH: &str = "/v1/llm/catalog";
pub const CONFIG_PATH: &str = "/v1/settings/llm-config";
const LOGS_PATH: &str = "/v1/llm/server/logs";
const T_CATALOG: &str = "llm.catalog";
const T_CONFIG: &str = "llm.config";
const T_LOGS: &str = "llm.logs";
const T_STARTED: &str = "llm.started";
/// The value the daemon reads as "every layer on the GPU".
const ALL_LAYERS: i64 = 4_294_967_295;

const GPU_LAYERS: [(i64, &str); 5] = [(0, "CPU"), (8, "8"), (16, "16"), (32, "32"), (ALL_LAYERS, "All")];
const CTX: [(i64, &str); 6] = [
    (4096, "4K"),
    (8192, "8K"),
    (16384, "16K"),
    (32768, "32K"),
    (65536, "64K"),
    (131072, "128K"),
];
const KV_TYPES: [(&str, &str); 4] = [("f16", "F16"), ("q8_0", "Q8_0"), ("q5_0", "Q5_0"), ("q4_0", "Q4_0")];
const VISION_DETAIL: [(i64, &str); 3] = [
    (256, "llm.vision.detailFast"),
    (576, "llm.vision.detailBalanced"),
    (1024, "llm.vision.detailHigh"),
];
const N_BATCH: [Option<i64>; 6] = [None, Some(512), Some(1024), Some(2048), Some(4096), Some(8192)];
const N_UBATCH: [Option<i64>; 6] = [None, Some(128), Some(256), Some(512), Some(1024), Some(2048)];

#[derive(Debug, Default)]
pub struct State {
    pub catalog: Option<Value>,
    pub config: TabData,
    pub logs: Option<Vec<Value>>,
    /// Why the server did not start (from start or a switch).
    pub start_error: Option<String>,
    pub show_all: bool,
    pub advanced: bool,
    /// Draft text fields for the external OpenAI-compatible server.
    pub ext_url: String,
    pub ext_model: String,
    pub ext_key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Start,
    Stop,
    Download(String),
    Cancel(String),
    Delete(String),
    Use(String),
    /// The vision projector, or none (`""`).
    Mmproj(String),
    /// A config field, saved at once.
    Config(&'static str, Value),
    RefreshCatalog,
    RefreshLogs,
    ShowAll(bool),
    Advanced(bool),
}

pub fn on_enter() -> Vec<Request> {
    [(CATALOG_PATH, T_CATALOG), (CONFIG_PATH, T_CONFIG), (LOGS_PATH, T_LOGS)]
        .into_iter()
        .map(|(p, t)| Request::Fetch(Fetch::get(p, t)))
        .collect()
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        let catalog = || vec![Fetch::get(CATALOG_PATH, T_CATALOG)];
        // (starting and stopping switch the server on and off in it)
        let config = || vec![Fetch::get(CONFIG_PATH, T_CONFIG)];
        let file = |f: &str| json!({ "filename": f });
        match msg {
            Msg::Start => {
                self.start_error = None;
                vec![
                    Request::post("/v1/llm/server/start", json!({}))
                        .tagged(T_STARTED)
                        .then(config()),
                ]
            }
            Msg::Stop => vec![Request::post("/v1/llm/server/stop", json!({})).then(config())],
            Msg::Download(f) => vec![Request::post("/v1/llm/download/start", file(&f)).then(catalog())],
            Msg::Cancel(f) => vec![Request::post("/v1/llm/download/cancel", file(&f)).then(catalog())],
            Msg::Delete(f) => vec![Request::post("/v1/llm/download/delete", file(&f)).then(catalog())],
            Msg::Use(f) => {
                self.start_error = None;
                vec![
                    Request::post("/v1/llm/server/switch-model", file(&f))
                        .tagged(T_STARTED)
                        .then(catalog()),
                ]
            }
            Msg::Mmproj(f) => {
                self.start_error = None;
                vec![
                    Request::post("/v1/llm/server/switch-mmproj", file(&f))
                        .tagged(T_STARTED)
                        .then(catalog()),
                ]
            }
            Msg::Config(key, v) => {
                let Some(cfg) = self.config.value.as_mut().and_then(Value::as_object_mut) else {
                    return vec![];
                };
                cfg.insert(key.into(), v);
                vec![Request::post(CONFIG_PATH, Value::Object(cfg.clone()))]
            }
            Msg::RefreshCatalog => vec![Request::post("/v1/llm/catalog/refresh", json!({})).then(catalog())],
            Msg::RefreshLogs => vec![Request::Fetch(Fetch::get(LOGS_PATH, T_LOGS))],
            Msg::ShowAll(on) => {
                self.show_all = on;
                vec![]
            }
            Msg::Advanced(on) => {
                self.advanced = on;
                vec![]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: T_CATALOG, value } => self.catalog = Some(value.clone()),
                Fetched::Json { tag: T_CONFIG, value } => {
                    let s = |k: &str| value.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    self.ext_url = s("external_base_url");
                    self.ext_model = s("external_model");
                    self.ext_key = s("external_api_key");
                    self.config = TabData {
                        value: Some(value.clone()),
                        dirty: false,
                    }
                }
                Fetched::Json { tag: T_LOGS, value } => {
                    // A list, or `{ logs }` as the command tunnel answers.
                    let list = value.as_array().or_else(|| value.get("logs").and_then(Value::as_array));
                    self.logs = list.cloned();
                }
                // Start answers 200 with `ok: false` and why.
                Fetched::Called {
                    tag: T_STARTED,
                    response,
                } if response.get("ok").and_then(Value::as_bool) == Some(false) => {
                    self.start_error = response.get("error").and_then(Value::as_str).map(str::to_string);
                }
                _ => {}
            }
        }
    }
}

/// A catalog entry as a row shows it, with any live download over it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub filename: String,
    pub family: String,
    pub family_name: String,
    pub quant: String,
    pub size_gb: f32,
    pub state: LlmDownloadState,
    pub progress: f32,
    pub status: Option<String>,
    pub recommended: bool,
    pub advanced: bool,
    pub is_mmproj: bool,
    pub max_ctx: i64,
}

/// The catalog's entries, in its order, with live download state laid over.
pub fn entries(catalog: &Value, live: &[LlmDownloadItem]) -> Vec<Entry> {
    let live: HashMap<&str, &LlmDownloadItem> = live.iter().map(|d| (d.filename.as_str(), d)).collect();
    catalog
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let b = |k: &str| e.get(k).and_then(Value::as_bool).unwrap_or(false);
            let filename = s("filename");
            if filename.is_empty() {
                return None;
            }
            let state: LlmDownloadState = e
                .get("state")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let mut out = Entry {
                family: s("family_id"),
                family_name: s("family_name"),
                quant: s("quant"),
                size_gb: e.get("size_gb").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                state,
                progress: e.get("progress").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                status: None,
                recommended: b("recommended"),
                advanced: b("advanced"),
                is_mmproj: b("is_mmproj") || filename.to_ascii_lowercase().contains("mmproj"),
                max_ctx: e.get("max_context_length").and_then(Value::as_i64).unwrap_or(0),
                filename,
            };
            if let Some(d) = live.get(out.filename.as_str()) {
                (out.state, out.progress, out.status) = (d.state, d.progress, d.status_msg.clone());
            }
            Some(out)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub entries: Option<Vec<Entry>>,
    pub active: String,
    pub active_mmproj: String,
    pub config: Option<Value>,
    pub logs: Option<Vec<Value>>,
    pub status: Option<Value>,
    pub start_error: Option<String>,
    pub show_all: bool,
    pub advanced: bool,
    pub ext_url: String,
    pub ext_model: String,
    pub ext_key: String,
}

pub fn model(s: &State, status: Option<&Value>, live: Option<&Vec<LlmDownloadItem>>) -> Model {
    let cat_str = |k: &str| {
        s.catalog
            .as_ref()
            .and_then(|c| c.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Model {
        entries: s
            .catalog
            .as_ref()
            .map(|c| entries(c, live.map_or(&[][..], |v| v.as_slice()))),
        active: cat_str("active_model"),
        active_mmproj: cat_str("active_mmproj"),
        config: s.config.value.clone(),
        logs: s.logs.clone(),
        status: status.cloned(),
        start_error: s.start_error.clone(),
        show_all: s.show_all,
        advanced: s.advanced,
        ext_url: s.ext_url.clone(),
        ext_model: s.ext_model.clone(),
        ext_key: s.ext_key.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::page(SettingsMsg::Llm(m))
}

pub fn view(m: &Model) -> Vec<El> {
    let is_external = m.config.as_ref().and_then(|c| c.get("runtime")).and_then(Value::as_str) == Some("openai_compat");
    let mut els = vec![server(m)];
    if !is_external {
        els.extend(models(m));
    }
    if let Some(cfg) = &m.config {
        els.push(inference(m, cfg));
    }
    els.push(logs(m));
    els
}

/// A small heading in a section (a group of options, a sub-setting).
fn label(s: String) -> El {
    text(s).css("font-size: 12px").foreground(Token::SecondaryText)
}

fn server(m: &Model) -> El {
    let st = m.status.as_ref();
    let s = |k: &str| {
        st.and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let state = s("status");
    let (tone, said) = match state.as_str() {
        "running" => (Tone::Good, t("llm.status.running")),
        "loading" | "starting" => (Tone::Warn, t("chat.status.loading")),
        "stopped" => (Tone::Idle, t("chat.status.stopped")),
        "" => (Tone::Idle, t("common.loading")),
        other => (Tone::Idle, other.to_string()),
    };
    let mut detail = s("model_name");
    let n_ctx = st.and_then(|v| v.get("n_ctx")).and_then(Value::as_i64).unwrap_or(0);
    if n_ctx > 0 {
        detail += &format!(" · {n_ctx} ctx");
    }
    for (k, l) in [("supports_tools", "tools"), ("supports_vision", "vision")] {
        if st.and_then(|v| v.get(k)).and_then(Value::as_bool) == Some(true) {
            detail += &format!(" · {l}");
        }
    }
    let go = if matches!(state.as_str(), "running" | "loading" | "starting") {
        button(t("chat.btn.stop"), act(msg(Msg::Stop))).button_style(ButtonKind::Destructive)
    } else {
        // (not before it is known whether it runs)
        button(t("chat.btn.start"), act(msg(Msg::Start)))
            .button_style(ButtonKind::Primary)
            .disabled(state.is_empty())
    };
    let mut c = vec![
        hstack(
            widgets::Space::S,
            [
                dot_el(tone),
                text(said).bold().css("flex-shrink: 0"),
                text(detail)
                    .css("overflow: hidden; white-space: nowrap; text-overflow: ellipsis")
                    .foreground(Token::SecondaryText)
                    .fill_width()
                    .css("align-self: auto"),
                go,
            ],
        )
        .vertical_alignment(VerticalAlignment::Center)
        .fill_width()
        .semantics(Semantics::new(Role::Status).live()),
        threers::ui::view::divider(),
    ];
    let error = m
        .start_error
        .clone()
        .or_else(|| Some(s("start_error")).filter(|e| !e.is_empty()));
    if let Some(e) = error {
        c.push(widgets::error_el(e));
    }
    if let Some(cfg) = &m.config {
        for (key, label, desc) in [
            ("enabled", "llm.enabled", "llm.enabledDesc"),
            ("autostart", "llm.autostart", "llm.autostartDesc"),
        ] {
            if let Some(on) = cfg.get(key).and_then(Value::as_bool) {
                let row = toggle_el(&t(label), &t(desc), on, msg(Msg::Config(key, json!(!on))));
                let off = key == "autostart" && cfg.get("enabled") == Some(&json!(false));
                c.push(row.disabled(off));
            }
        }
    }
    inset_group(t("llm.section.server"), c)
}

/// One model file: its family, quantisation and size; downloading it (and
/// how far), choosing it, deleting it.
fn entry_row(e: &Entry, active: bool, use_msg: Msg) -> El {
    let star = if e.recommended { " ★" } else { "" };
    let mut meta = format!("{} · {}", e.filename, crate::format::gb(e.size_gb));
    if e.max_ctx > 0 {
        meta += &format!(" · {}K ctx", e.max_ctx / 1024);
    }
    let f = e.filename.clone();
    let mut top = vec![
        vstack(
            widgets::Space::XXS,
            [
                text(format!("{} · {}{star}", e.family_name, e.quant)).bold().wraps(),
                muted_el(meta),
            ],
        )
        .alignment(HorizontalAlignment::Leading)
        .fill_width(),
    ];
    match e.state {
        LlmDownloadState::Downloading => {
            top.push(button(t("llm.btn.cancel"), act(msg(Msg::Cancel(f)))).button_style(ButtonKind::Destructive));
        }
        LlmDownloadState::Downloaded if active => {
            top.push(pill(t("llm.btn.selected"), Tint::Accent));
        }
        LlmDownloadState::Downloaded => {
            top.push(button(t("llm.btn.select"), act(msg(use_msg))).button_style(ButtonKind::Primary));
            top.push(button(t("llm.btn.delete"), act(msg(Msg::Delete(f)))).button_style(ButtonKind::DestructivePlain));
        }
        _ => top.push(button(t("llm.btn.download"), act(msg(Msg::Download(f))))),
    }
    let mut parts = vec![hstack(widgets::Space::S, top).fill_width()];
    if e.state == LlmDownloadState::Downloading {
        parts.push(progress_el(e.progress));
        if let Some(s) = &e.status {
            parts.push(muted_el(s.as_str()));
        }
    }
    vstack(widgets::Space::XS, parts)
        .alignment(HorizontalAlignment::Leading)
        .padding_edges(Edge::Vertical, widgets::Space::S)
        .padding_edges(Edge::Horizontal, widgets::Space::M)
        .corner_radius(8.0)
        .border(if active { Token::Accent } else { Token::Border }, 1.0)
        .fill_width()
        .semantics(Semantics::new(Role::ListItem).label(e.filename.as_str()))
}

fn models(m: &Model) -> Vec<El> {
    let Some(all) = &m.entries else {
        return vec![inset_group(t("llm.section.models"), [widgets::loading_el()])];
    };
    let mut c = vec![];
    if m.active.is_empty() {
        c.push(muted_el(t("llm.status.noModel")));
    }
    // The model in use and what is on disk first, then what is recommended,
    // then (when asked for) everything else not hidden as advanced.
    let text_models = all.iter().filter(|e| !e.is_mmproj);
    let (mut shown, mut rest): (Vec<&Entry>, Vec<&Entry>) = text_models.partition(|e| {
        e.filename == m.active || matches!(e.state, LlmDownloadState::Downloaded | LlmDownloadState::Downloading)
    });
    shown.sort_by_key(|e| e.filename != m.active);
    rest.retain(|e| !e.advanced);
    let (recommended, others): (Vec<&Entry>, Vec<&Entry>) = rest.into_iter().partition(|e| e.recommended);
    for e in &shown {
        c.push(entry_row(e, e.filename == m.active, Msg::Use(e.filename.clone())));
    }
    if !recommended.is_empty() {
        c.push(
            text(t("llm.recommended"))
                .css("font-size: 11px")
                .bold()
                .foreground(Token::SecondaryText)
                .padding_edges(Edge::Top, widgets::Space::S),
        );
        for e in &recommended {
            c.push(entry_row(e, false, Msg::Use(e.filename.clone())));
        }
    }
    if m.show_all {
        for e in &others {
            c.push(entry_row(e, false, Msg::Use(e.filename.clone())));
        }
    }
    let more = if m.show_all {
        t("app.showFewer")
    } else {
        tf("app.showAllModels", &[("n", &others.len().to_string())])
    };
    c.push(hstack(
        widgets::Space::S,
        [
            button(more, act(msg(Msg::ShowAll(!m.show_all)))).button_style(ButtonKind::Plain),
            button(t("llm.btn.refresh"), act(msg(Msg::RefreshCatalog))).button_style(ButtonKind::Plain),
        ],
    ));
    let mut els = vec![inset_group(t("llm.section.models"), c)];

    // The vision projectors of the model in use's family.
    let family = all.iter().find(|e| e.filename == m.active).map(|e| e.family.clone());
    let projectors: Vec<El> = all
        .iter()
        .filter(|e| e.is_mmproj && family.as_ref().is_some_and(|f| *f == e.family))
        .map(|e| {
            let on = e.filename == m.active_mmproj;
            // Choosing the one in use again turns vision off.
            let next = if on { String::new() } else { e.filename.clone() };
            entry_row(e, on, Msg::Mmproj(next))
        })
        .collect();
    if !projectors.is_empty() {
        els.push(inset_group(t("llm.section.mmproj"), projectors));
    }
    els
}

/// The model editors chat with by default (`LlmConfig::code_model`'s default).
const CODE_MODEL: &str = "Qwen2.5.1-Coder-7B-Instruct-Q4_K_M.gguf";

/// The suggestion modes (`LlmConfig::suggest`), with their labels.
const SUGGEST: [(&str, &str); 3] = [
    ("local", "app.llm.suggestLocal"),
    ("tiny", "app.llm.suggestTiny"),
    ("full", "app.llm.suggestFull"),
];

fn ext_field(placeholder: &str, value: Binding<Shell, String>, dirty: bool, key: &'static str, draft: String) -> El {
    let save_val = {
        let trimmed = draft.trim();
        if trimmed.is_empty() {
            Value::Null
        } else {
            json!(trimmed)
        }
    };
    let save = msg(Msg::Config(key, save_val));
    let mut row = vec![text_field(placeholder, value).on_submit(act(save.clone())).fill_width()];
    if dirty {
        row.push(button(t("common.save"), act(save)).button_style(ButtonKind::Primary));
    }
    widgets::roomy(hstack(widgets::Space::S, row))
}

fn inference(m: &Model, cfg: &Value) -> El {
    let i = |k: &str| cfg.get(k).and_then(Value::as_i64);
    let s = |k: &str| cfg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let b = |k: &str| cfg.get(k).and_then(Value::as_bool).unwrap_or(false);
    let set = |k: &'static str, v: Value| msg(Msg::Config(k, v));
    let runtimes = [
        ("llama_cpp", "llama.cpp"),
        ("rlx", "RLX"),
        ("openai_compat", "OpenAI API"),
    ];
    let now = s("runtime");
    let runtime_picker = setting_el(
        &t("app.llm.runtime"),
        None,
        "",
        choices_el(
            runtimes
                .iter()
                .map(|(v, l)| (l.to_string(), set("runtime", json!(v))))
                .collect(),
            runtimes.iter().position(|(v, _)| *v == now),
        ),
    );
    if now == "openai_compat" {
        let url_binding = Binding::new(
            |s: &Shell| super::state(s).llm.ext_url.clone(),
            |s: &mut Shell, v| super::state_mut(s).llm.ext_url = v,
        );
        let model_binding = Binding::new(
            |s: &Shell| super::state(s).llm.ext_model.clone(),
            |s: &mut Shell, v| super::state_mut(s).llm.ext_model = v,
        );
        let key_binding = Binding::new(
            |s: &Shell| super::state(s).llm.ext_key.clone(),
            |s: &mut Shell, v| super::state_mut(s).llm.ext_key = v,
        );
        let allow_remote = b("external_allow_remote");
        let vision = b("external_vision");
        let ctx = i("ctx_size");
        let shown = ctx.map_or_else(|| "auto".to_string(), |v| format!("{v} tokens"));
        let mut ctx_opts: Vec<(Option<i64>, String)> = vec![(None, "auto".into())];
        ctx_opts.extend(CTX.iter().map(|(v, l)| (Some(*v), l.to_string())));
        let ctx_at = ctx_opts.iter().position(|(v, _)| *v == ctx);
        let c = vec![
            runtime_picker,
            setting_el(
                "Server URL",
                None,
                "OpenAI-compatible server base URL (e.g. Splash, oMLX, LM Studio, Ollama).",
                ext_field(
                    "http://127.0.0.1:8098",
                    url_binding,
                    m.ext_url.trim() != s("external_base_url").trim(),
                    "external_base_url",
                    m.ext_url.clone(),
                ),
            ),
            setting_el(
                "Model ID",
                None,
                "Leave blank to auto-select the first model returned by /v1/models.",
                ext_field(
                    "auto-detect from /v1/models",
                    model_binding,
                    m.ext_model.trim() != s("external_model").trim(),
                    "external_model",
                    m.ext_model.clone(),
                ),
            ),
            setting_el(
                "API key",
                None,
                "Optional Bearer token sent in the Authorization header.",
                ext_field(
                    "optional",
                    key_binding,
                    m.ext_key.trim() != s("external_api_key").trim(),
                    "external_api_key",
                    m.ext_key.clone(),
                ),
            ),
            toggle_el(
                "Allow remote server",
                "Off by default (loopback only). Enable only if you trust a non-localhost host with EEG chat context.",
                allow_remote,
                set("external_allow_remote", json!(!allow_remote)),
            ),
            toggle_el(
                "Force vision support",
                "Send images even if /v1/models does not advertise vision capability.",
                vision,
                set("external_vision", json!(!vision)),
            ),
            setting_el(
                &t("llm.inference.ctxSize"),
                Some(&shown),
                &t("llm.inference.ctxSizeDesc"),
                choices_el(
                    ctx_opts
                        .into_iter()
                        .map(|(v, l)| (l, set("ctx_size", v.map_or(Value::Null, |n| json!(n)))))
                        .collect(),
                    ctx_at,
                ),
            ),
        ];
        return inset_group(t("llm.section.inference"), c);
    }
    let layers = i("n_gpu_layers");
    // Context sizes the model in use was trained for, and Auto.
    let max_ctx = m
        .entries
        .iter()
        .flatten()
        .find(|e| e.filename == m.active)
        .map_or(0, |e| e.max_ctx);
    let ctx = i("ctx_size");
    let shown = ctx.map_or_else(|| "auto".to_string(), |v| format!("{v} tokens"));
    let mut ctx_opts: Vec<(Option<i64>, String)> = vec![(None, "auto".into())];
    ctx_opts.extend(
        CTX.iter()
            .filter(|(v, _)| max_ctx == 0 || *v <= max_ctx)
            .map(|(v, l)| (Some(*v), l.to_string())),
    );
    let ctx_at = ctx_opts.iter().position(|(v, _)| *v == ctx);
    let par = i("parallel");
    let mut c = vec![
        runtime_picker,
        setting_el(
            &t("llm.inference.gpuLayers"),
            None,
            &t("llm.inference.gpuLayersDesc"),
            choices_el(
                GPU_LAYERS
                    .iter()
                    .map(|(v, l)| (l.to_string(), set("n_gpu_layers", json!(v))))
                    .collect(),
                GPU_LAYERS.iter().position(|(v, _)| Some(*v) == layers),
            ),
        ),
        setting_el(
            &t("llm.inference.ctxSize"),
            Some(&shown),
            &t("llm.inference.ctxSizeDesc"),
            choices_el(
                ctx_opts
                    .into_iter()
                    .map(|(v, l)| (l, set("ctx_size", v.map_or(Value::Null, |n| json!(n)))))
                    .collect(),
                ctx_at,
            ),
        ),
        // Models by use: Ask's (the one chosen below), and editors' — the
        // same, or another run beside it.
        setting_el(
            &t("app.llm.textModel"),
            Some(m.active.trim_end_matches(".gguf")).filter(|a| !a.is_empty()),
            &t("app.llm.textModelDesc"),
            El::div(""),
        ),
        {
            let now = s("code_model");
            let mut opts: Vec<(String, String)> = vec![(String::new(), t("app.llm.sameAsText"))];
            for e in m.entries.iter().flatten().filter(|e| !e.is_mmproj) {
                let recommended = e.filename == CODE_MODEL;
                let have = e.state == LlmDownloadState::Downloaded;
                if (have && e.filename != m.active) || recommended {
                    let label = if have {
                        e.family_name.clone()
                    } else {
                        format!("{} ({})", e.family_name, t("app.llm.willDownload"))
                    };
                    if !opts.iter().any(|(f, _)| *f == e.filename) {
                        opts.push((e.filename.clone(), label));
                    }
                }
            }
            let at = opts.iter().position(|(f, _)| *f == now).or(Some(0));
            setting_el(
                &t("app.llm.codeModel"),
                None,
                &t("app.llm.codeModelDesc"),
                choices_el(
                    opts.into_iter()
                        .map(|(f, l)| (l, set("code_model", json!(f))))
                        .collect(),
                    at,
                ),
            )
        },
        // The Ask box's suggestions: the local model always; the models opt-in.
        setting_el(
            &t("app.llm.suggest"),
            None,
            &t("app.llm.suggestDesc"),
            choices_el(
                SUGGEST.iter().map(|(v, l)| (t(l), set("suggest", json!(v)))).collect(),
                SUGGEST.iter().position(|(v, _)| *v == s("suggest")).or(Some(0)),
            ),
        ),
        setting_el(
            &t("llm.inference.parallel"),
            None,
            &t("llm.inference.parallelDesc"),
            choices_el(
                [1, 2, 4]
                    .iter()
                    .map(|v| (v.to_string(), set("parallel", json!(v))))
                    .collect(),
                [1, 2, 4].iter().position(|v| Some(*v) == par),
            ),
        ),
    ];
    let adv = if m.advanced { advanced(cfg) } else { vec![] };
    c.push(disclosure_group(
        t("settings.group.advanced"),
        m.advanced,
        |s: &mut crate::shell::Shell, open| s.perform(msg(Msg::Advanced(open))),
        adv,
    ));
    inset_group(t("llm.section.inference"), c)
}

/// The settings most leave alone.
fn advanced(cfg: &Value) -> Vec<El> {
    let i = |k: &str| cfg.get(k).and_then(Value::as_i64);
    let s = |k: &str| cfg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let set = |k: &'static str, v: Value| msg(Msg::Config(k, v));
    let mut adv: Vec<El> = vec![];
    let b = |k: &str| cfg.get(k).and_then(Value::as_bool).unwrap_or(false);
    for (key, label, desc) in [
        ("autoload_mmproj", "llm.mmproj.autoload", "llm.mmproj.autoloadDesc"),
        ("no_mmproj_gpu", "llm.mmproj.noGpu", "llm.mmproj.noGpuDesc"),
        (
            "flash_attention",
            "llm.inference.flashAttn",
            "llm.inference.flashAttnDesc",
        ),
        (
            "offload_kqv",
            "llm.inference.offloadKqv",
            "llm.inference.offloadKqvDesc",
        ),
        (
            "attn_rot_disabled",
            "llm.inference.attnRot",
            "llm.inference.attnRotDesc",
        ),
    ] {
        if cfg.get(key).is_none() {
            continue;
        }
        // The rotation is stored as "disabled": the switch shows it on.
        let on = if key == "attn_rot_disabled" { !b(key) } else { b(key) };
        let next = if key == "attn_rot_disabled" { on } else { !on };
        adv.push(toggle_el(&t(label), &t(desc), on, set(key, json!(next))));
    }
    let now = i("vision_min_tokens").unwrap_or(576);
    adv.push(setting_el(
        &t("llm.vision.detail"),
        None,
        &t("llm.vision.detailDesc"),
        choices_el(
            VISION_DETAIL
                .iter()
                .map(|(n, l)| (t(l), set("vision_min_tokens", json!(n))))
                .collect(),
            VISION_DETAIL.iter().position(|(n, _)| *n == now),
        ),
    ));
    let mut kv = vec![];
    for (key, name) in [
        ("cache_type_k", "llm.inference.kvCacheK"),
        ("cache_type_v", "llm.inference.kvCacheV"),
    ] {
        let now = s(key);
        let now = if now.is_empty() { "f16".to_string() } else { now };
        kv.push(label(t(name)));
        kv.push(choices_el(
            KV_TYPES
                .iter()
                .map(|(v, l)| (l.to_string(), set(key, json!(v))))
                .collect(),
            KV_TYPES.iter().position(|(v, _)| *v == now),
        ));
    }
    adv.push(setting_el(
        &t("llm.inference.kvCacheType"),
        None,
        &t("llm.inference.kvCacheTypeDesc"),
        vstack(widgets::Space::S, kv)
            .alignment(HorizontalAlignment::Leading)
            .fill_width(),
    ));
    let mut batch = vec![];
    for (key, name, options) in [
        ("n_batch", "llm.inference.nBatch", &N_BATCH[..]),
        ("n_ubatch", "llm.inference.nUbatch", &N_UBATCH[..]),
    ] {
        let now = i(key);
        batch.push(label(t(name)));
        batch.push(choices_el(
            options
                .iter()
                .map(|v| {
                    (
                        v.map_or("auto".into(), |n| n.to_string()),
                        set(key, v.map_or(Value::Null, |n| json!(n))),
                    )
                })
                .collect(),
            options.iter().position(|v| *v == now),
        ));
    }
    adv.push(setting_el(
        &t("llm.inference.prefill"),
        None,
        &t("llm.inference.prefillDesc"),
        vstack(widgets::Space::S, batch)
            .alignment(HorizontalAlignment::Leading)
            .fill_width(),
    ));
    adv
}

fn logs(m: &Model) -> El {
    let mut c = vec![end_row_el([
        button(t("apiStatus.refresh"), act(msg(Msg::RefreshLogs))).button_style(ButtonKind::Plain)
    ])];
    match &m.logs {
        None => c.push(widgets::loading_el()),
        Some(l) if l.is_empty() => c.push(muted_el(t("app.llm.noLog"))),
        Some(l) => {
            let lines: Vec<String> = l
                .iter()
                .rev()
                .take(40)
                .rev()
                .map(|e| {
                    let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    let line = s("message");
                    let level = s("level");
                    if line.is_empty() {
                        e.to_string()
                    } else {
                        format!("{level:>5} {line}")
                    }
                })
                .collect();
            c.push(
                text(lines.join("\n"))
                    .css("font-family: monospace; font-size: 11px; line-height: 16px; white-space: pre-wrap; padding: 8px 12px; border-radius: 6px")
                    .background(Token::Separator)
                    .fill_width(),
            );
        }
    }
    inset_group(t("app.llm.serverLog"), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Value {
        json!({
            "active_model": "a-Q4.gguf",
            "active_mmproj": "",
            "entries": [
                { "filename": "a-Q4.gguf", "family_id": "a", "family_name": "A", "quant": "Q4", "size_gb": 0.5, "state": "downloaded", "recommended": true, "max_context_length": 32768 },
                { "filename": "a-Q8.gguf", "family_id": "a", "family_name": "A", "quant": "Q8", "size_gb": 0.9, "state": "not_downloaded", "advanced": true },
                { "filename": "a-mmproj.gguf", "family_id": "a", "family_name": "A", "quant": "F16", "size_gb": 0.1, "state": "downloaded", "is_mmproj": true },
                { "filename": "b-Q4.gguf", "family_id": "b", "family_name": "B", "quant": "Q4", "size_gb": 2.0, "state": "not_downloaded", "recommended": true }
            ]
        })
    }

    #[test]
    fn live_downloads_lay_over_the_catalog() {
        let live = [LlmDownloadItem {
            filename: "b-Q4.gguf".into(),
            state: LlmDownloadState::Downloading,
            progress: 0.4,
            status_msg: Some("400 / 1000 MB".into()),
            ..LlmDownloadItem::default()
        }];
        let e = entries(&catalog(), &live);
        assert_eq!(e.len(), 4);
        let b = e.iter().find(|x| x.filename == "b-Q4.gguf").unwrap();
        assert_eq!((b.state, b.progress), (LlmDownloadState::Downloading, 0.4));
        assert!(e.iter().find(|x| x.filename == "a-mmproj.gguf").unwrap().is_mmproj);
    }

    #[test]
    fn actions_send_the_filename_and_start_errors_are_kept() {
        let mut s = State::default();
        let sent = s.update(Msg::Use("b-Q4.gguf".into()));
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (path.as_str(), body),
            ("/v1/llm/server/switch-model", &json!({ "filename": "b-Q4.gguf" }))
        );
        s.receive(&[Fetched::Called {
            tag: T_STARTED,
            response: json!({ "ok": false, "error": "selected model is not downloaded" }),
        }]);
        assert_eq!(s.start_error.as_deref(), Some("selected model is not downloaded"));
        s.update(Msg::Start);
        assert_eq!(s.start_error, None, "a new start clears it");
    }

    #[test]
    fn config_edits_keep_the_rest() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: T_CONFIG,
            value: json!({ "ctx_size": null, "tools": { "enabled": true } }),
        }]);
        let sent = s.update(Msg::Config("ctx_size", json!(8192)));
        assert_eq!(
            sent,
            [Request::post(
                CONFIG_PATH,
                json!({ "ctx_size": 8192, "tools": { "enabled": true } })
            )]
        );
    }

    #[test]
    fn external_config_fields_sync_into_drafts() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: T_CONFIG,
            value: json!({
                "runtime": "openai_compat",
                "external_base_url": "http://127.0.0.1:8098",
                "external_model": "qwen4-35b-a3b-uncensored",
                "external_api_key": "tok",
            }),
        }]);
        assert_eq!(s.ext_url, "http://127.0.0.1:8098");
        assert_eq!(s.ext_model, "qwen4-35b-a3b-uncensored");
        assert_eq!(s.ext_key, "tok");
    }
}

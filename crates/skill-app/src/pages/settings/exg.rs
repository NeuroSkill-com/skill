// SPDX-License-Identifier: GPL-3.0-only
//! Settings → EXG: where EEG inference runs, the EEG embedding model (which
//! one, its weights, the HNSW index, re-embedding), the signal filters and
//! FFT backend, and epoch overlap. A port of ExgTab.svelte with
//! EegModelTab.svelte and ExgModelPickerSection.svelte in it.
//!
//! Choosing a model family goes through the daemon (`/v1/models/select-family`),
//! which decides which config fields that sets; the web picker still carries
//! its own copy of that mapping. Picking a local weights file needs a file
//! dialog and stays the Tauri app's for now.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, Tint, button, hstack, inset_group, pill, text, vstack};
use threers::ui::{Role, Semantics};

use super::{Msg as SettingsMsg, TabData};
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{
    self, El, Tone, act, choices_el, dot_el, muted_el, note_el, progress_el, row_el, setting_el, toggle_el,
};

pub const DEVICE_PATH: &str = "/v1/settings/exg-inference-device";
pub const FILTER_PATH: &str = "/v1/settings/filter-config";
pub const OVERLAP_PATH: &str = "/v1/settings/embedding-overlap";
pub const FFT_PATH: &str = "/v1/settings/eeg-fft-backend";
pub const MODEL_PATH: &str = "/v1/models/config";
pub const CATALOG_PATH: &str = "/v1/models/exg-catalog";
pub const AUTO_DOWNLOAD_PATH: &str = "/v1/settings/exg-auto-download-weights";
pub const ESTIMATE_PATH: &str = "/v1/models/estimate-reembed";
pub const REEMBED_CONFIG_PATH: &str = "/v1/settings/reembed-config";

const T_DEVICE: &str = "exg.device";
const T_FILTER: &str = "exg.filter";
const T_OVERLAP: &str = "exg.overlap";
const T_FFT: &str = "exg.fft";
const T_FFT_SET: &str = "exg.fft.set";
const T_MODEL: &str = "exg.model";
const T_CATALOG: &str = "exg.catalog";
const T_AUTO: &str = "exg.auto";
const T_ESTIMATE: &str = "exg.estimate";
const T_REEMBED_CONFIG: &str = "exg.reembed-config";

const HIGH_PASS: [Option<f64>; 5] = [None, Some(0.5), Some(1.0), Some(4.0), Some(8.0)];
const LOW_PASS: [Option<f64>; 4] = [None, Some(30.0), Some(50.0), Some(100.0)];
const OVERLAPS: [(&str, f64); 5] = [
    ("0 s — none", 0.0),
    ("1.25 s — 25%", 1.25),
    ("2.5 s — 50%", 2.5),
    ("3.75 s — 75%", 3.75),
    ("4.5 s — 90%", 4.5),
];
const HNSW_M: [i64; 4] = [8, 16, 32, 64];
const HNSW_EF: [i64; 4] = [50, 100, 200, 400];
/// Product and library names, not translated.
const FFT_NAMES: [(&str, &str); 10] = [
    ("cpu", "CPU (rustfft)"),
    ("accelerate", "Accelerate"),
    ("rlx-cpu", "rlx CPU"),
    ("metal", "Metal"),
    ("ane", "Neural Engine"),
    ("cuda", "CUDA"),
    ("rocm", "ROCm"),
    ("xdna", "XDNA"),
    ("gpu", "wgpu"),
    ("vulkan", "Vulkan"),
];

#[derive(Debug, Default)]
pub struct State {
    pub device: Option<String>,
    pub filter: TabData,
    pub overlap: Option<f64>,
    pub fft: Option<Value>,
    pub fft_error: Option<String>,
    pub model: TabData,
    pub catalog: Option<Value>,
    pub auto_download: Option<bool>,
    pub estimate: Option<Value>,
    pub reembed_config: TabData,
    pub reembedding: bool,
    /// Every family listed, not only the one in use.
    pub show_all: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Device(&'static str),
    /// A filter-config field, saved at once.
    Filter(&'static str, Value),
    Overlap(f64),
    Fft(String),
    /// A model-config field (HNSW), saved at once.
    Model(&'static str, Value),
    SelectFamily(String),
    Download,
    CancelDownload,
    AutoDownload(bool),
    Reembed,
    /// A re-embed config field, saved at once.
    ReembedConfig(&'static str, Value),
    ShowAll(bool),
}

pub fn on_enter() -> Vec<Request> {
    [
        (DEVICE_PATH, T_DEVICE),
        (FILTER_PATH, T_FILTER),
        (OVERLAP_PATH, T_OVERLAP),
        (FFT_PATH, T_FFT),
        (MODEL_PATH, T_MODEL),
        (CATALOG_PATH, T_CATALOG),
        (AUTO_DOWNLOAD_PATH, T_AUTO),
        (ESTIMATE_PATH, T_ESTIMATE),
        (REEMBED_CONFIG_PATH, T_REEMBED_CONFIG),
    ]
    .into_iter()
    .map(|(p, t)| Request::Fetch(Fetch::get(p, t)))
    .collect()
}

/// `{ value }` of a settings getter.
fn value(v: &Value) -> &Value {
    v.get("value").unwrap_or(v)
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Device(d) => {
                self.device = Some(d.into());
                vec![Request::post(DEVICE_PATH, json!({ "value": d }))]
            }
            Msg::Filter(key, v) => save_field(&mut self.filter, FILTER_PATH, key, v),
            Msg::Overlap(secs) => {
                self.overlap = Some(secs);
                vec![
                    Request::post(OVERLAP_PATH, json!({ "value": secs }))
                        .then(vec![Fetch::get(OVERLAP_PATH, T_OVERLAP)]),
                ]
            }
            Msg::Fft(b) => {
                self.fft_error = None;
                vec![
                    Request::post(FFT_PATH, json!({ "value": b }))
                        .tagged(T_FFT_SET)
                        .then(vec![Fetch::get(FFT_PATH, T_FFT)]),
                ]
            }
            Msg::Model(key, v) => save_field(&mut self.model, MODEL_PATH, key, v),
            Msg::SelectFamily(family) => vec![
                Request::post("/v1/models/select-family", json!({ "family": family })).then(vec![
                    Fetch::get(MODEL_PATH, T_MODEL),
                    Fetch::get(CATALOG_PATH, T_CATALOG),
                ]),
            ],
            Msg::Download => vec![Request::post("/v1/models/trigger-weights-download", json!({}))],
            Msg::CancelDownload => vec![Request::post("/v1/models/cancel-weights-download", json!({}))],
            Msg::AutoDownload(on) => {
                self.auto_download = Some(on);
                vec![Request::post(AUTO_DOWNLOAD_PATH, json!({ "value": on }))]
            }
            Msg::Reembed => {
                if self.reembedding {
                    return vec![];
                }
                self.reembedding = true;
                vec![
                    Request::post("/v1/models/trigger-reembed", json!({}))
                        .tagged("exg.reembedded")
                        .then(vec![Fetch::get(ESTIMATE_PATH, T_ESTIMATE)]),
                ]
            }
            Msg::ReembedConfig(key, v) => save_field(&mut self.reembed_config, REEMBED_CONFIG_PATH, key, v),
            Msg::ShowAll(on) => {
                self.show_all = on;
                vec![]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            match f {
                Fetched::Json { tag, value: v } => match *tag {
                    T_DEVICE => {
                        // A saved "mlx" (no longer offered) runs on Metal: Auto on a Mac.
                        let d = value(v).as_str().unwrap_or("auto");
                        self.device = Some(if d == "mlx" { "auto" } else { d }.to_string());
                    }
                    T_FILTER => self.filter = loaded(v),
                    T_OVERLAP => self.overlap = value(v).as_f64(),
                    T_FFT => self.fft = Some(v.clone()),
                    T_MODEL => self.model = loaded(v),
                    T_CATALOG => self.catalog = Some(v.clone()),
                    T_AUTO => self.auto_download = value(v).as_bool(),
                    T_ESTIMATE => self.estimate = Some(v.clone()),
                    T_REEMBED_CONFIG => self.reembed_config = loaded(v),
                    _ => {}
                },
                Fetched::Called {
                    tag: T_FFT_SET,
                    response,
                } => {
                    if response.get("ok").and_then(Value::as_bool) == Some(false) {
                        self.fft_error = response.get("error").and_then(Value::as_str).map(str::to_string);
                    }
                }
                Fetched::Called {
                    tag: "exg.reembedded", ..
                } => self.reembedding = false,
                _ => {}
            }
        }
        if error.is_some_and(|e| e.contains("trigger-reembed")) {
            self.reembedding = false;
        }
    }
}

fn loaded(v: &Value) -> TabData {
    TabData {
        value: Some(v.clone()),
        dirty: false,
    }
}

/// Sets `key` in a struct config and sends the whole of it back.
fn save_field(data: &mut TabData, path: &str, key: &'static str, v: Value) -> Vec<Request> {
    let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) else {
        return vec![];
    };
    cfg.insert(key.into(), v);
    vec![Request::post(path, Value::Object(cfg.clone()))]
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub device: Option<String>,
    pub filter: Option<Value>,
    pub overlap: Option<f64>,
    pub fft: Option<Value>,
    pub fft_error: Option<String>,
    pub model: Option<Value>,
    pub catalog: Option<Value>,
    pub auto_download: Option<bool>,
    pub estimate: Option<Value>,
    pub reembed_config: Option<Value>,
    pub reembedding: bool,
    pub show_all: bool,
    pub status: Option<Value>,
}

pub fn model(s: &State, status: Option<&Value>) -> Model {
    Model {
        device: s.device.clone(),
        filter: s.filter.value.clone(),
        overlap: s.overlap,
        fft: s.fft.clone(),
        fft_error: s.fft_error.clone(),
        model: s.model.value.clone(),
        catalog: s.catalog.clone(),
        auto_download: s.auto_download,
        estimate: s.estimate.clone(),
        reembed_config: s.reembed_config.value.clone(),
        reembedding: s.reembedding,
        show_all: s.show_all,
        status: status.cloned(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Exg(m))
}

fn hz(v: Option<f64>) -> String {
    v.map_or_else(|| t("common.off"), |h| format!("{h} Hz"))
}

/// Chips over `options`, the one equal to `now` lit.
fn chips_of<T: PartialEq + Clone>(
    options: &[T],
    now: Option<&T>,
    label: impl Fn(&T) -> String,
    action: impl Fn(&T) -> Action,
) -> El {
    let selected = now.and_then(|n| options.iter().position(|o| o == n));
    choices_el(options.iter().map(|o| (label(o), action(o))).collect(), selected)
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![];

    // ── Where inference runs ─────────────────────────────────────────────
    let devices = ["auto", "gpu", "cpu"];
    let device = m.device.as_deref().unwrap_or("auto");
    let desc = |d: &str| match d {
        "gpu" => t("settings.inferenceDeviceGpuDesc"),
        "cpu" => t("settings.inferenceDeviceCpuDesc"),
        _ => t("settings.inferenceDeviceAutoDesc"),
    };
    let label = |d: &str| match d {
        "gpu" => t("settings.inferenceDeviceGpu"),
        "cpu" => t("settings.inferenceDeviceCpu"),
        _ => t("settings.inferenceDeviceAuto"),
    };
    els.push(inset_group(
        t("settings.inferenceDevice"),
        [
            muted_el(t("settings.inferenceDeviceDesc")),
            choices_el(
                devices.iter().map(|d| (label(d), msg(Msg::Device(d)))).collect(),
                devices.iter().position(|d| *d == device),
            ),
            muted_el(format!(
                "{} {}",
                desc(device),
                t("settings.inferenceDeviceExgRestartHint")
            )),
        ],
    ));
    els.extend(model_section(m));

    // ── Filters and FFT ──────────────────────────────────────────────────
    let mut c = vec![];
    if let Some(f) = &m.filter {
        let notches = [Some("Hz60"), Some("Hz50"), None];
        let now = f.get("notch").and_then(Value::as_str);
        c.push(setting_el(
            &t("settings.powerlineNotch"),
            None,
            "",
            chips_of(
                &notches,
                Some(&now),
                |n| match n {
                    Some("Hz60") => format!("{} · {}", t("settings.us60Hz"), t("settings.us60HzSub")),
                    Some(_) => format!("{} · {}", t("settings.eu50Hz"), t("settings.eu50HzSub")),
                    None => format!("{} · {}", t("common.off"), t("settings.noNotch")),
                },
                |n| msg(Msg::Filter("notch", n.map_or(Value::Null, |v| json!(v)))),
            ),
        ));
        for (title, key, options) in [
            (t("settings.highPassCutoff"), "high_pass_hz", &HIGH_PASS[..]),
            (t("settings.lowPassCutoff"), "low_pass_hz", &LOW_PASS[..]),
        ] {
            let now = f.get(key).and_then(Value::as_f64);
            c.push(setting_el(
                &title,
                None,
                "",
                chips_of(
                    options,
                    Some(&now),
                    |v| hz(*v),
                    |v| msg(Msg::Filter(key, v.map_or(Value::Null, |h| json!(h)))),
                ),
            ));
        }
    } else {
        c.push(widgets::loading_el());
    }
    if let Some(fft) = &m.fft {
        let active = fft.get("active").and_then(Value::as_str).unwrap_or("");
        let name = |b: &str| {
            if b == "auto" {
                t("settings.fftBackendAuto")
            } else {
                FFT_NAMES
                    .iter()
                    .find(|(id, _)| *id == b)
                    .map_or(b.to_string(), |(_, n)| n.to_string())
            }
        };
        let mut options = vec!["auto".to_string()];
        options.extend(
            fft.get("available")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string)),
        );
        let now = fft.get("value").and_then(Value::as_str).unwrap_or("auto").to_string();
        let mut control = vec![chips_of(
            &options,
            Some(&now),
            |b| name(b),
            |b| msg(Msg::Fft(b.clone())),
        )];
        if let Some(e) = &m.fft_error {
            control.push(note_el(
                tf("settings.fftBackendRefused", &[("reason", e)]),
                Token::Destructive,
            ));
        }
        c.push(setting_el(
            &t("settings.fftBackend"),
            Some(&tf("settings.fftBackendActive", &[("backend", &name(active))])),
            &t("settings.fftBackendDesc"),
            vstack(widgets::Space::S, control)
                .alignment(HorizontalAlignment::Leading)
                .fill_width(),
        ));
    }
    els.push(inset_group(t("settings.signalProcessing"), c));

    // ── How epochs overlap ───────────────────────────────────────────────
    let selected = m
        .overlap
        .and_then(|n| OVERLAPS.iter().position(|(_, v)| (*v - n).abs() < 1e-3));
    els.push(inset_group(
        t("settings.eegEmbedding"),
        [setting_el(
            &t("settings.epochOverlap"),
            None,
            &t("settings.overlapDescription"),
            choices_el(
                OVERLAPS
                    .iter()
                    .map(|(l, v)| (l.to_string(), msg(Msg::Overlap(*v))))
                    .collect(),
                selected,
            ),
        )],
    ));
    els
}

/// The EEG embedding model: its state, which one, its weights, the index,
/// re-embedding.
fn model_section(m: &Model) -> Vec<El> {
    let mut els = vec![encoder(m), families(m)];
    els.extend(m.model.as_ref().map(index));
    els.push(coverage(m));
    els
}

/// The model in use: its state and its weights.
fn encoder(m: &Model) -> El {
    let st = m.status.as_ref();
    let sb = |k: &str| st.and_then(|s| s.get(k)).and_then(Value::as_bool).unwrap_or(false);
    let ss = |k: &str| st.and_then(|s| s.get(k)).and_then(Value::as_str).map(str::to_string);
    let sf = |k: &str| st.and_then(|s| s.get(k)).and_then(Value::as_f64);
    let active_name = m
        .catalog
        .as_ref()
        .and_then(|c| c.get("active_model"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (tone, state) = if sb("encoder_loaded") {
        (Tone::Good, t("model.ready"))
    } else if sb("downloading_weights") {
        (Tone::Warn, t("model.downloading"))
    } else if sb("weights_found") {
        (Tone::Idle, t("model.weightsReadyConnectHeadset"))
    } else {
        (Tone::Bad, t("model.notFoundInCache"))
    };
    let mut c = vec![
        hstack(
            widgets::Space::S,
            [
                dot_el(tone),
                text(active_name).css("font-size: 16px").bold(),
                text(state).foreground(Token::SecondaryText),
            ],
        )
        .semantics(Semantics::new(Role::Status).live()),
    ];
    if let Some(d) = ss("encoder_describe") {
        c.push(muted_el(d));
    }
    if let Some(p) = ss("weights_path") {
        c.push(row_el(&t("model.weightsPath"), &p));
    }
    c.push(row_el(
        &t("model.embeddingsToday"),
        &st.and_then(|s| s.get("embeddings_today"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .to_string(),
    ));
    if let Some(avg) = sf("avg_embed_ms").filter(|v| *v > 0.0) {
        c.push(muted_el(tf("model.embedSpeedAvg", &[("ms", &format!("{avg:.0}"))])));
    }
    if let Some(db) = ss("daily_db_path").filter(|p| !p.is_empty()) {
        c.push(row_el(&t("model.todaysDb"), &db));
    }
    // The weights: download (with its progress), or cancel it.
    if sb("downloading_weights") {
        c.push(progress_el(sf("download_progress").unwrap_or(0.0) as f32));
        if let Some(said) = ss("download_status_msg") {
            c.push(muted_el(said));
        }
        c.push(button(t("model.cancelDownload"), act(msg(Msg::CancelDownload))).button_style(ButtonKind::Destructive));
    } else if !sb("weights_found") {
        c.push(button(t("model.download"), act(msg(Msg::Download))).button_style(ButtonKind::Primary));
    }
    if sb("download_needs_restart") {
        c.push(muted_el(t("model.takesEffectRestart")));
    }
    let auto = m.auto_download.unwrap_or(false);
    c.push(toggle_el(
        &t("model.autoDownloadWeights"),
        &t("model.autoDownloadWeightsDesc"),
        auto,
        msg(Msg::AutoDownload(!auto)),
    ));
    inset_group(t("model.encoder"), c)
}

/// Which model: every family of the catalog, the active one marked.
fn families(m: &Model) -> El {
    let c = match &m.catalog {
        None => vec![widgets::loading_el()],
        Some(cat) => {
            let active = cat.get("active_family").and_then(Value::as_str).unwrap_or("");
            // The one in use first; the rest when asked for.
            let mut families: Vec<(&String, &Value)> = cat
                .get("families")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .collect();
            families.sort_by_key(|(id, _)| *id != active);
            let total = families.len();
            if !m.show_all {
                families.truncate(1);
            }
            let mut rows: Vec<El> = families
                .into_iter()
                .map(|(id, fam)| {
                    let s = |k: &str| fam.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    let on = id == active;
                    let params = fam.get("params_m").and_then(Value::as_f64).unwrap_or(0.0);
                    let dim = fam.get("embed_dim").and_then(Value::as_i64).unwrap_or(0);
                    let tags: Vec<&str> = fam
                        .get("tags")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    let mut row = vec![
                        vstack(
                            widgets::Space::XXS,
                            [
                                text(s("name")).bold(),
                                muted_el(format!("{params:.0}M params · {dim}d · {}", tags.join(", "))),
                            ],
                        )
                        .alignment(HorizontalAlignment::Leading)
                        .fill_width(),
                    ];
                    if fam.get("weights_cached").and_then(Value::as_bool) == Some(true) {
                        row.push(note_el(t("app.cached"), Token::Success));
                    }
                    if on {
                        row.push(pill(t("common.active"), Tint::Accent));
                    } else {
                        row.push(button(
                            t("llm.discovered.useBtn"),
                            act(msg(Msg::SelectFamily(id.clone()))),
                        ));
                    }
                    widgets::choice(hstack(widgets::Space::M, row), s("name"), on, None)
                })
                .collect();
            let label = if m.show_all {
                t("app.showOnlyModel")
            } else {
                tf("app.showAllModels", &[("n", &total.to_string())])
            };
            rows.push(button(label, act(msg(Msg::ShowAll(!m.show_all)))).button_style(ButtonKind::Plain));
            rows
        }
    };
    inset_group(t("model.backend"), c)
}

/// The search index the embeddings go into.
fn index(cfg: &Value) -> El {
    let mut c = vec![];
    for (title, desc, key, options) in [
        (
            t("model.connectivity"),
            t("model.connectivityDesc"),
            "hnsw_m",
            &HNSW_M[..],
        ),
        (
            t("model.buildQuality"),
            t("model.buildQualityDesc"),
            "hnsw_ef_construction",
            &HNSW_EF[..],
        ),
    ] {
        let now = cfg.get(key).and_then(Value::as_i64);
        c.push(setting_el(
            &title,
            None,
            &desc,
            chips_of(
                options,
                now.as_ref(),
                |v| v.to_string(),
                |v| msg(Msg::Model(key, json!(v))),
            ),
        ));
    }
    c.push(muted_el(t("model.takesEffectRestart")));
    inset_group(t("model.hnswIndex"), c)
}

/// How much is embedded, and doing the rest.
fn coverage(m: &Model) -> El {
    let mut c = vec![];
    if let Some(e) = &m.estimate {
        let n = |k: &str| e.get(k).and_then(Value::as_i64).unwrap_or(0);
        let total = n("total_epochs").max(n("embedded") + n("missing"));
        if total == 0 {
            c.push(muted_el(t("model.reembedNoData")));
        } else {
            c.push(
                text(tf(
                    "model.coverageSummary",
                    &[
                        ("embedded", &n("embedded").to_string()),
                        ("total", &total.to_string()),
                        ("pct", &n("coverage_pct").to_string()),
                    ],
                ))
                .wraps(),
            );
            c.push(progress_el(n("coverage_pct") as f32 / 100.0));
            if n("missing") > 0 {
                c.push(muted_el(tf(
                    "model.coverageMissing",
                    &[("missing", &n("missing").to_string())],
                )));
                if n("eta_secs") > 0 {
                    c.push(muted_el(tf(
                        "model.coverageEta",
                        &[("eta", &crate::format::elapsed(n("eta_secs") as u64))],
                    )));
                }
            } else {
                c.push(muted_el(t("model.coverageComplete")));
            }
        }
        if let Some(idle) = e
            .get("idle_reembed")
            .filter(|i| i.get("active").and_then(Value::as_bool) == Some(true))
        {
            let s = |k: &str| idle.get(k).and_then(Value::as_i64).unwrap_or(0).to_string();
            let day = idle.get("current_day").and_then(Value::as_str).unwrap_or("");
            c.push(muted_el(tf(
                "model.idleReembedProcessing",
                &[("day", day), ("done", &s("done")), ("total", &s("total"))],
            )));
        }
    }
    c.push(muted_el(t("model.reembedDesc")));
    c.push(
        button(t("model.reembedBtn"), act(msg(Msg::Reembed)))
            .button_style(ButtonKind::Primary)
            .disabled(m.reembedding),
    );
    if let Some(rc) = &m.reembed_config {
        let on = rc.get("idle_reembed_enabled").and_then(Value::as_bool).unwrap_or(false);
        c.push(toggle_el(
            &t("model.idleReembed"),
            &t("model.idleReembedDesc"),
            on,
            msg(Msg::ReembedConfig("idle_reembed_enabled", json!(!on))),
        ));
    }
    inset_group(t("model.embeddingCoverage"), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_sent_as_the_daemon_reads_them() {
        let mut s = State::default();
        assert_eq!(
            s.update(Msg::Overlap(2.5))[0],
            Request::post(OVERLAP_PATH, json!({ "value": 2.5 })).then(vec![Fetch::get(OVERLAP_PATH, T_OVERLAP)])
        );
        assert_eq!(
            s.update(Msg::Device("cpu"))[0],
            Request::post(DEVICE_PATH, json!({ "value": "cpu" }))
        );
        s.receive(
            &[Fetched::Json {
                tag: T_FILTER,
                value: json!({ "notch": "Hz60", "low_pass_hz": 50.0, "sample_rate": 256.0 }),
            }],
            None,
        );
        let sent = s.update(Msg::Filter("notch", Value::Null));
        assert_eq!(
            sent,
            [Request::post(
                FILTER_PATH,
                json!({ "notch": null, "low_pass_hz": 50.0, "sample_rate": 256.0 })
            )]
        );
    }

    #[test]
    fn a_family_is_chosen_by_the_daemon_and_read_back() {
        let mut s = State::default();
        let sent = s.update(Msg::SelectFamily("luna-base".into()));
        let [Request::Call { path, body, then, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            (path.as_str(), body),
            ("/v1/models/select-family", &json!({ "family": "luna-base" }))
        );
        assert_eq!(then.len(), 2, "the config and the catalog, read again");
    }

    #[test]
    fn values_are_read_from_their_wrapper_and_mlx_reads_as_auto() {
        let mut s = State::default();
        s.receive(
            &[
                Fetched::Json {
                    tag: T_DEVICE,
                    value: json!({ "value": "mlx" }),
                },
                Fetched::Json {
                    tag: T_OVERLAP,
                    value: json!({ "value": 1.25 }),
                },
                Fetched::Json {
                    tag: T_AUTO,
                    value: json!({ "value": true }),
                },
            ],
            None,
        );
        assert_eq!(
            (s.device.as_deref(), s.overlap, s.auto_download),
            (Some("auto"), Some(1.25), Some(true))
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Embeddings: the text-embedding model (and where it runs), the
//! labels it left stale and re-embedding them, the label search index, auto
//! re-embedding, and the daemon watchdog. A port of EmbeddingsTab.svelte;
//! the index benchmark is still the Tauri app's.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, Tint, button, hstack, inset_group, pill, text, vstack};

use super::{Msg as SettingsMsg, TabData};
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::widgets::{
    self, El, Tone, act, choices_el, dot_el, end_row_el, muted_el, note_el, number_el, row_el, setting_el, toggle_el,
};

pub const MODEL_PATH: &str = "/v1/models/text-embedding";
pub const REEMBED_CONFIG_PATH: &str = "/v1/settings/reembed-config";
pub const WATCHDOG_PATH: &str = "/v1/settings/daemon-watchdog";
pub const INDEX_BACKEND_PATH: &str = "/v1/labels/index/backend";
const T_CATALOG: &str = "emb.catalog";
const T_MODEL: &str = "emb.model";
const T_APPLIED: &str = "emb.applied";
const T_STATUS: &str = "emb.status";
const T_REEMBEDDED: &str = "emb.reembedded";
const T_BACKEND: &str = "emb.backend";
const T_STATS: &str = "emb.stats";
const T_REEMBED_CONFIG: &str = "emb.reembed-config";
const T_WATCHDOG: &str = "emb.watchdog";

const DEVICES: [(&str, &str); 5] = [
    ("metal", "Metal"),
    ("cpu", "CPU"),
    ("gpu", "GPU / wgpu"),
    ("cuda", "CUDA"),
    ("rocm", "ROCm"),
];

#[derive(Debug, Default)]
pub struct State {
    pub catalog: Option<Vec<Value>>,
    /// The model as the daemon runs it.
    pub model: Option<Value>,
    /// What Apply would set: model, device, max sequence.
    pub pending: Option<(String, String, i64)>,
    pub applying: bool,
    pub stale: Option<i64>,
    pub reembedding: bool,
    pub backend: Option<Value>,
    pub stats: Option<Value>,
    pub reembed_config: TabData,
    pub watchdog: TabData,
    /// What the last apply / re-embed / rebuild did: whether it worked, and what to say.
    pub notice: Option<(bool, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Model(String),
    Device(String),
    MaxSeq(i64),
    Apply,
    Reembed,
    Backend(String),
    Rebuild,
    ReembedConfig(&'static str, Value),
    Watchdog(&'static str, Value),
}

fn status() -> Fetch {
    Fetch::get("/v1/labels/embedding-status", T_STATUS)
}

pub fn on_enter() -> Vec<Request> {
    [
        ("/v1/models/text-embedding/catalog", T_CATALOG),
        (MODEL_PATH, T_MODEL),
        ("/v1/labels/embedding-status", T_STATUS),
        (INDEX_BACKEND_PATH, T_BACKEND),
        ("/v1/labels/index/stats", T_STATS),
        (REEMBED_CONFIG_PATH, T_REEMBED_CONFIG),
        (WATCHDOG_PATH, T_WATCHDOG),
    ]
    .into_iter()
    .map(|(p, t)| Request::Fetch(Fetch::get(p, t)))
    .collect()
}

impl State {
    /// What the model would be after Apply: the pending choice, else what runs.
    pub fn choice(&self) -> (String, String, i64) {
        if let Some(p) = &self.pending {
            return p.clone();
        }
        let m = self.model.as_ref();
        let s = |k: &str| {
            m.and_then(|v| v.get(k))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        // A saved "mlx" runs on Metal.
        let device = match s("rlx_device").as_str() {
            "mlx" | "" => "metal".to_string(),
            d => d.to_string(),
        };
        let seq = m
            .and_then(|v| v.get("rlx_max_seq"))
            .and_then(Value::as_i64)
            .unwrap_or(512);
        (s("model"), device, seq)
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        let save = |data: &mut TabData, path: &str, key: &'static str, v: Value| {
            let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) else {
                return vec![];
            };
            cfg.insert(key.into(), v);
            vec![Request::post(path, Value::Object(cfg.clone()))]
        };
        match msg {
            Msg::Model(code) => {
                let (_, d, s) = self.choice();
                self.pending = Some((code, d, s));
            }
            Msg::Device(dev) => {
                let (c, _, s) = self.choice();
                self.pending = Some((c, dev, s));
            }
            Msg::MaxSeq(seq) => {
                let (c, d, _) = self.choice();
                self.pending = Some((c, d, seq.clamp(16, 4096)));
            }
            Msg::Apply => {
                let Some((model, device, seq)) = self.pending.clone() else {
                    return vec![];
                };
                self.applying = true;
                self.notice = None;
                // Loading the model can take a while: it runs beside the poll.
                return vec![
                    Request::post(
                        MODEL_PATH,
                        json!({ "model": model, "rlx_device": device, "rlx_max_seq": seq }),
                    )
                    .tagged(T_APPLIED)
                    .then(vec![Fetch::get(MODEL_PATH, T_MODEL), status()]),
                ];
            }
            Msg::Reembed => {
                if self.reembedding {
                    return vec![];
                }
                self.reembedding = true;
                self.notice = None;
                // The labels' text embeddings (not the EEG's: that is the EXG tab).
                return vec![
                    Request::post("/v1/labels/reembed", json!({}))
                        .tagged(T_REEMBEDDED)
                        .then(vec![status()]),
                ];
            }
            Msg::Backend(b) => {
                return vec![Request::post(INDEX_BACKEND_PATH, json!({ "backend": b })).then(vec![
                    Fetch::get(INDEX_BACKEND_PATH, T_BACKEND),
                    Fetch::get("/v1/labels/index/stats", T_STATS),
                ])];
            }
            Msg::Rebuild => {
                return vec![
                    Request::post("/v1/labels/index/rebuild", json!({}))
                        .then(vec![Fetch::get("/v1/labels/index/stats", T_STATS)]),
                ];
            }
            Msg::ReembedConfig(key, v) => return save(&mut self.reembed_config, REEMBED_CONFIG_PATH, key, v),
            Msg::Watchdog(key, v) => return save(&mut self.watchdog, WATCHDOG_PATH, key, v),
        }
        vec![]
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        let loaded = |v: &Value| TabData {
            value: Some(v.clone()),
            dirty: false,
        };
        for f in fetched {
            match f {
                Fetched::Json { tag, value } => match *tag {
                    T_CATALOG => self.catalog = value.as_array().cloned(),
                    T_MODEL => self.model = Some(value.clone()),
                    T_STATUS => self.stale = value.get("stale").and_then(Value::as_i64),
                    T_BACKEND => self.backend = Some(value.clone()),
                    T_STATS => self.stats = Some(value.clone()),
                    T_REEMBED_CONFIG => self.reembed_config = loaded(value),
                    T_WATCHDOG => self.watchdog = loaded(value),
                    _ => {}
                },
                Fetched::Called {
                    tag: T_APPLIED,
                    response,
                } => {
                    self.applying = false;
                    let ok = response.get("ok").and_then(Value::as_bool) == Some(true);
                    let model = response.get("model").and_then(Value::as_str).unwrap_or("").to_string();
                    let error = response
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    if ok {
                        self.pending = None;
                    }
                    self.notice = Some(if ok {
                        (true, format!("{} — {model}", t("embeddings.modelApplied")))
                    } else {
                        (false, format!("{} — {error}", t("embeddings.modelFailed")))
                    });
                }
                Fetched::Called {
                    tag: T_REEMBEDDED,
                    response,
                } => {
                    self.reembedding = false;
                    let ok = response.get("ok").and_then(Value::as_bool) == Some(true);
                    let n = response.get("updated").and_then(Value::as_u64).unwrap_or(0).to_string();
                    let e = response
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    self.notice = Some(if ok {
                        (true, tf("labels.reindex.done", &[("updated", &n)]))
                    } else {
                        (false, tf("labels.reindex.error", &[("error", &e)]))
                    });
                }
                _ => {}
            }
        }
        if let Some(e) = error {
            if e.contains("text-embedding") && self.applying {
                self.applying = false;
                self.notice = Some((false, format!("{} — {e}", t("embeddings.modelFailed"))));
            }
            if e.contains("labels/reembed") && self.reembedding {
                self.reembedding = false;
                self.notice = Some((false, tf("labels.reindex.error", &[("error", e)])));
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub catalog: Option<Vec<Value>>,
    pub running: String,
    pub choice: (String, String, i64),
    pub pending: bool,
    pub applying: bool,
    pub stale: Option<i64>,
    pub reembedding: bool,
    pub backend: Option<Value>,
    pub stats: Option<Value>,
    pub reembed_config: Option<Value>,
    pub watchdog: Option<Value>,
    pub notice: Option<(bool, String)>,
}

pub fn model(s: &State) -> Model {
    Model {
        catalog: s.catalog.clone(),
        running: s
            .model
            .as_ref()
            .and_then(|m| m.get("model"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        choice: s.choice(),
        pending: s.pending.is_some(),
        applying: s.applying,
        stale: s.stale,
        reembedding: s.reembedding,
        backend: s.backend.clone(),
        stats: s.stats.clone(),
        reembed_config: s.reembed_config.value.clone(),
        watchdog: s.watchdog.value.clone(),
        notice: s.notice.clone(),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Embeddings(m))
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els: Vec<El> = m.notice.iter().map(|(ok, said)| widgets::said_el(*ok, said)).collect();
    els.extend([model_section(m), stale_section(m), index_section(m)]);
    els.extend(m.reembed_config.as_ref().map(auto_section));
    els.extend(m.watchdog.as_ref().map(watchdog_section));
    els
}

/// The model.
fn model_section(m: &Model) -> El {
    let (code, device, seq) = &m.choice;
    let mut c = vec![muted_el(t("embeddings.sharedNote"))];
    match &m.catalog {
        None => c.push(widgets::loading_el()),
        Some(models) => {
            for e in models {
                let ec = e.get("code").and_then(Value::as_str).unwrap_or("").to_string();
                let on = ec == *code;
                let dim = e.get("dim").and_then(Value::as_i64).unwrap_or(0);
                let mut row = vec![
                    vstack(
                        widgets::Space::XXS,
                        [
                            text(ec.clone()).bold().wraps(),
                            muted_el(e.get("description").and_then(Value::as_str).unwrap_or("")),
                        ],
                    )
                    .alignment(HorizontalAlignment::Leading)
                    .fill_width(),
                    note_el(format!("{dim}d"), Token::SecondaryText).css("flex-shrink: 0; white-space: nowrap"),
                ];
                if ec == m.running {
                    row.push(pill(t("common.active"), Tint::Accent));
                }
                let choose = msg(Msg::Model(ec.clone()));
                c.push(widgets::choice(hstack(widgets::Space::M, row), ec, on, Some(choose)));
            }
        }
    }
    c.push(setting_el(
        &t("embeddings.rlxDevice"),
        None,
        &t("embeddings.rlxHint"),
        choices_el(
            DEVICES
                .iter()
                .map(|(v, l)| (l.to_string(), msg(Msg::Device(v.to_string()))))
                .collect(),
            DEVICES.iter().position(|(v, _)| *v == device),
        ),
    ));
    c.push(setting_el(
        &t("embeddings.rlxMaxSeq"),
        None,
        "",
        number_el(*seq, &seq.to_string(), (16, 16, 4096), |v| msg(Msg::MaxSeq(v))),
    ));
    let label = t(if m.applying { "common.saving" } else { "common.apply" });
    c.push(end_row_el([button(label, act(msg(Msg::Apply)))
        .button_style(ButtonKind::Primary)
        .disabled(!m.pending || m.applying)]));
    inset_group(t("embeddings.model"), c)
}

/// The labels a change of model left behind.
fn stale_section(m: &Model) -> El {
    let mut row = vec![];
    if let Some(n) = m.stale.filter(|n| *n > 0) {
        row.push(dot_el(Tone::Warn));
        row.push(text(format!("{n} {}", t("embeddings.stale"))).modify(widgets::warn_tone));
    }
    let label = t(if m.reembedding {
        "embeddings.reembedding"
    } else {
        "embeddings.reembedBtn"
    });
    row.push(button(label, act(msg(Msg::Reembed))).disabled(m.reembedding));
    inset_group(
        t("embeddings.reembed"),
        [muted_el(t("embeddings.reembedDesc")), hstack(widgets::Space::M, row)],
    )
}

/// The label search index.
fn index_section(m: &Model) -> El {
    let mut c = vec![muted_el(t("embeddings.indexBackendDesc"))];
    if let Some(b) = &m.backend {
        let now = b.get("backend").and_then(Value::as_str).unwrap_or("hnsw").to_string();
        let available: Vec<String> = b
            .get("available")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let selected = available.iter().position(|v| *v == now);
        c.push(choices_el(
            available
                .iter()
                .map(|v| (t(&format!("embeddings.indexBackend.{v}")), msg(Msg::Backend(v.clone()))))
                .collect(),
            selected,
        ));
        c.push(muted_el(t(&format!("embeddings.indexBackend.{now}Desc"))));
    }
    if let Some(st) = &m.stats {
        let n = |k: &str| st.get(k).and_then(Value::as_u64).unwrap_or(0);
        c.push(row_el(
            &t("app.embeddings.nodes"),
            &tf(
                "app.embeddings.nodeCounts",
                &[
                    ("text", &n("text_nodes").to_string()),
                    ("context", &n("context_nodes").to_string()),
                    ("eeg", &n("eeg_nodes").to_string()),
                ],
            ),
        ));
        let total = st
            .get("memory")
            .and_then(|m| m.get("total_bytes"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        c.push(row_el(&t("embeddings.indexMemory"), &crate::format::bytes(total)));
    }
    c.push(button(t("embeddings.indexRebuild"), act(msg(Msg::Rebuild))));
    inset_group(t("embeddings.indexBackend"), c)
}

/// Re-embedding on its own.
fn auto_section(rc: &Value) -> El {
    let mut c = vec![muted_el(t("embeddings.autoReembed.desc"))];
    for (key, label) in [
        ("auto_labels", "embeddings.autoReembed.labels"),
        ("auto_eeg", "embeddings.autoReembed.eeg"),
        ("auto_screenshots", "embeddings.autoReembed.screenshots"),
    ] {
        let on = rc.get(key).and_then(Value::as_bool).unwrap_or(false);
        c.push(toggle_el(&t(label), "", on, msg(Msg::ReembedConfig(key, json!(!on)))));
    }
    for (key, label, step, min, max) in [
        ("batch_size", "embeddings.autoReembed.batchSize", 1, 1, 100),
        ("batch_delay_ms", "embeddings.autoReembed.batchDelay", 10, 0, 5000),
    ] {
        let v = rc.get(key).and_then(Value::as_i64).unwrap_or(min);
        c.push(setting_el(
            &t(label),
            None,
            "",
            number_el(v, &v.to_string(), (step, min, max), move |x| {
                msg(Msg::ReembedConfig(key, json!(x)))
            }),
        ));
    }
    inset_group(t("embeddings.autoReembed.title"), c)
}

/// Keeping the daemon up.
fn watchdog_section(w: &Value) -> El {
    let on = w.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let mut c = vec![toggle_el(
        &t("embeddings.watchdog.enabled"),
        &t("embeddings.watchdog.desc"),
        on,
        msg(Msg::Watchdog("enabled", json!(!on))),
    )];
    if on {
        let v = w.get("timeout_secs").and_then(Value::as_i64).unwrap_or(10);
        c.push(setting_el(
            &t("embeddings.watchdog.timeout"),
            None,
            "",
            number_el(v, &format!("{v} s"), (5, 5, 120), |x| {
                msg(Msg::Watchdog("timeout_secs", json!(x)))
            }),
        ));
    }
    inset_group(t("embeddings.watchdog.title"), c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_embedding_re_embeds_the_labels_not_the_eeg() {
        let mut s = State::default();
        let sent = s.update(Msg::Reembed);
        let [Request::Call { path, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, "/v1/labels/reembed");
        assert!(
            crate::daemon::action_timeout(path).as_secs() >= 600,
            "runs beside the poll"
        );
        assert!(s.update(Msg::Reembed).is_empty(), "not twice at once");
        s.receive(
            &[Fetched::Called {
                tag: T_REEMBEDDED,
                response: json!({ "ok": true, "updated": 12 }),
            }],
            None,
        );
        assert!(!s.reembedding);
    }

    #[test]
    fn a_model_choice_waits_for_apply_and_sends_all_three() {
        let mut s = State::default();
        s.receive(
            &[Fetched::Json {
                tag: T_MODEL,
                value: json!({ "model": "nomic-ai/nomic-embed-text-v1.5", "rlx_device": "mlx", "rlx_max_seq": 512 }),
            }],
            None,
        );
        assert_eq!(s.choice().1, "metal", "a saved mlx runs on Metal");
        assert!(s.update(Msg::Apply).is_empty(), "nothing chosen yet");
        s.update(Msg::Model("BAAI/bge-small-en-v1.5".into()));
        s.update(Msg::MaxSeq(9000));
        let sent = s.update(Msg::Apply);
        let [Request::Call { body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            *body,
            json!({ "model": "BAAI/bge-small-en-v1.5", "rlx_device": "metal", "rlx_max_seq": 4096 })
        );
        s.receive(
            &[Fetched::Called {
                tag: T_APPLIED,
                response: json!({ "ok": false, "error": "load failed" }),
            }],
            None,
        );
        assert!(s.pending.is_some(), "a failed apply keeps the choice to try again");
        assert!(!s.notice.unwrap().0);
    }
}

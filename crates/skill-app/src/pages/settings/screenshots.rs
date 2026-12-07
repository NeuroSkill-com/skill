// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Screenshots: capture on or off and what is captured (saved at
//! once), the capture parameters and embedding model (saved with Apply),
//! the OCR engine, re-embedding, and the capture pipeline's live numbers.
//! A port of ScreenshotsTab.svelte and its sections; the macOS
//! screen-recording permission notice is still the Tauri app's (it asks
//! about the Tauri app's own permission).

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::view::{HorizontalAlignment, button, hstack, inset_group, vstack};

use super::{Msg as SettingsMsg, TabData};
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::t;
use crate::pages::Action;
use crate::widgets::{
    self, El, act, choices_el, color, end_row_el, muted_el, number_el, row_el, setting_el, toggle_el,
};

pub const PATH: &str = "/v1/settings/screenshot/config";
pub const TAG: &str = "settings.screenshots";
const ESTIMATE_PATH: &str = "/v1/settings/screenshot/estimate-reembed";
const ESTIMATE: &str = "settings.screenshots.estimate";
const SAVED: &str = "settings.screenshots.saved";
const REEMBEDDED: &str = "settings.screenshots.reembedded";

/// The switches, saved as soon as they are flipped: (field, label, description).
pub const SWITCHES: [(&str, &str, &str); 6] = [
    ("enabled", "screenshots.enableToggle", "screenshots.enableDesc"),
    (
        "session_only",
        "screenshots.sessionOnlyToggle",
        "screenshots.sessionOnlyDesc",
    ),
    ("ocr_enabled", "screenshots.ocrToggle", "screenshots.ocrToggleDesc"),
    ("use_gpu", "screenshots.gpuToggle", "screenshots.gpuToggleDesc"),
    (
        "user_screenshot_enabled",
        "screenshots.userScreenshotToggle",
        "screenshots.userScreenshotDesc",
    ),
    (
        "clipboard_image_enabled",
        "screenshots.clipboardImageToggle",
        "screenshots.clipboardImageDesc",
    ),
];
/// The ranges: (field, min, max, step), as the web sliders.
pub const INTERVAL: (&str, i64, i64, i64) = ("interval_secs", 5, 60, 5);
pub const IMAGE_SIZE: (&str, i64, i64, i64) = ("image_size", 224, 1536, 32);
pub const QUALITY: (&str, i64, i64, i64) = ("quality", 10, 100, 5);
const BACKENDS: [(&str, &str); 3] = [
    ("rlx", "screenshots.backendRlx"),
    ("mmproj", "screenshots.backendMmproj"),
    ("llm-vlm", "screenshots.backendLlmVlm"),
];

#[derive(Debug, Default)]
pub struct State {
    pub config: TabData,
    pub estimate: Option<Value>,
    pub reembedding: bool,
    /// After a save that changed the embedding model: how many are stale.
    pub model_changed: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// Flip a switch (saved at once).
    Switch(&'static str),
    /// Set a field (saved with Apply).
    Set(&'static str, Value),
    Apply,
    Reembed,
    DismissModelChanged,
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get(PATH, TAG), estimate()]
}

fn estimate() -> Request {
    Request::get(ESTIMATE_PATH, ESTIMATE)
}

fn save(cfg: &Value) -> Request {
    Request::post(PATH, cfg.clone())
        .tagged(SAVED)
        .then(vec![Fetch::get(ESTIMATE_PATH, ESTIMATE)])
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        let data = &mut self.config;
        match msg {
            Msg::Switch(key) => {
                let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) else {
                    return vec![];
                };
                let on = cfg.get(key).and_then(Value::as_bool).unwrap_or(false);
                cfg.insert(key.into(), json!(!on));
                // A switch saves what Apply has waiting too, as the web tab's save does.
                data.dirty = false;
                vec![save(data.value.as_ref().unwrap())]
            }
            Msg::Set(key, v) => {
                if let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) {
                    cfg.insert(key.into(), v);
                    data.dirty = true;
                }
                vec![]
            }
            Msg::Apply => match &data.value {
                Some(cfg) if data.dirty => {
                    data.dirty = false;
                    vec![save(cfg)]
                }
                _ => vec![],
            },
            Msg::Reembed => {
                if self.reembedding {
                    return vec![];
                }
                self.reembedding = true;
                self.model_changed = None;
                vec![
                    Request::post("/v1/settings/screenshot/rebuild-embeddings", json!({}))
                        .tagged(REEMBEDDED)
                        .then(vec![Fetch::get(ESTIMATE_PATH, ESTIMATE)]),
                ]
            }
            Msg::DismissModelChanged => {
                self.model_changed = None;
                vec![]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched], error: Option<&str>) {
        for f in fetched {
            match f {
                Fetched::Json { tag: TAG, value } if !self.config.dirty => {
                    self.config = TabData {
                        value: Some(value.clone()),
                        dirty: false,
                    }
                }
                Fetched::Json { tag: ESTIMATE, value } => self.estimate = Some(value.clone()).filter(|v| !v.is_null()),
                Fetched::Called { tag: SAVED, response } => {
                    if response.get("model_changed").and_then(Value::as_bool) == Some(true) {
                        self.model_changed = Some(response.get("stale_count").and_then(Value::as_i64).unwrap_or(0));
                    }
                }
                Fetched::Called { tag: REEMBEDDED, .. } => self.reembedding = false,
                _ => {}
            }
        }
        if error.is_some_and(|e| e.contains("rebuild-embeddings")) {
            self.reembedding = false;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub config: TabData,
    pub estimate: Option<Value>,
    pub reembedding: bool,
    pub model_changed: Option<i64>,
    pub metrics: Option<Value>,
    pub mac: bool,
}

pub fn model(s: &State, metrics: Option<&Value>) -> Model {
    Model {
        config: s.config.clone(),
        estimate: s.estimate.clone(),
        reembedding: s.reembedding,
        model_changed: s.model_changed,
        metrics: metrics.cloned(),
        mac: cfg!(target_os = "macos"),
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Screenshots(m))
}

/// A range setting as a stepper: (field, min, max, step), shown with `unit`.
fn range(cfg: &Value, r: (&'static str, i64, i64, i64), unit: &str) -> El {
    let (key, min, max, step) = r;
    let v = cfg.get(key).and_then(Value::as_i64).unwrap_or(min);
    number_el(v, &format!("{v} {unit}"), (step, min, max), |d| {
        msg(Msg::Set(key, json!(d)))
    })
}

/// Apply, lit while there are changes waiting (the capture and OCR
/// sections each have one, as on the web tab; they save the same changes).
fn apply_bar(dirty: bool) -> El {
    end_row_el([button(t("common.apply"), act(msg(Msg::Apply)))
        .button_style(ButtonKind::Primary)
        .disabled(!dirty)])
}

/// Microseconds as milliseconds, one decimal.
fn ms(us: Option<f64>) -> String {
    us.map_or("—".into(), |u| {
        format!("{} ms", crate::format::decimal(u / 1000.0, 1))
    })
}

pub fn view(m: &Model) -> Vec<El> {
    let Some(cfg) = &m.config.value else {
        return vec![widgets::loading_el()];
    };
    let on = |k: &str| cfg.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut els = vec![inset_group(
        t("screenshots.title"),
        SWITCHES
            .iter()
            .map(|(key, label, desc)| toggle_el(&t(label), &t(desc), on(key), msg(Msg::Switch(key)))),
    )];
    els.extend(m.model_changed.map(model_changed));
    els.extend([capture(m, cfg), ocr(m, cfg), reembed(m), pipeline(m)]);
    els
}

/// A setting by its keys.
fn setting(name: &str, value: Option<&str>, desc: &str, control: El) -> El {
    setting_el(&t(name), value, &t(desc), control)
}

/// The model changed: what it left behind, and re-embedding it.
fn model_changed(stale: i64) -> El {
    inset_group(
        t("screenshots.modelChanged"),
        [
            muted_el(format!(
                "{} · {stale} {}",
                t("screenshots.modelChangedDesc"),
                t("screenshots.stale")
            )),
            hstack(
                widgets::Space::S,
                [
                    button(t("screenshots.reembedNowBtn"), act(msg(Msg::Reembed))).button_style(ButtonKind::Primary),
                    button(t("common.dismiss"), act(msg(Msg::DismissModelChanged))).button_style(ButtonKind::Plain),
                ],
            ),
        ],
    )
    .fixed_color("border-color", &widgets::css_rgba(color::WARN()))
}

/// Capture parameters and model: changed here, saved with Apply.
fn capture(m: &Model, cfg: &Value) -> El {
    let backend = cfg.get("embed_backend").and_then(Value::as_str).unwrap_or("rlx");
    let mut model = vec![choices_el(
        BACKENDS
            .iter()
            .map(|(v, l)| (t(l), msg(Msg::Set("embed_backend", json!(v)))))
            .collect(),
        BACKENDS.iter().position(|(v, _)| *v == backend),
    )];
    if backend == "rlx" {
        model.push(muted_el(t("screenshots.modelNomic")));
    }
    let size_hint = format!(
        "{} 768 {}",
        t("screenshots.imageSizeRecommended"),
        t("screenshots.imageSizeUnit")
    );
    inset_group(
        t("screenshots.interval"),
        [
            setting(
                "screenshots.interval",
                None,
                "screenshots.intervalDesc",
                range(cfg, INTERVAL, &t("screenshots.intervalUnit")),
            ),
            setting(
                "screenshots.imageSize",
                Some(&size_hint),
                "screenshots.imageSizeDesc",
                range(cfg, IMAGE_SIZE, &t("screenshots.imageSizeUnit")),
            ),
            setting(
                "screenshots.quality",
                None,
                "screenshots.qualityDesc",
                range(cfg, QUALITY, ""),
            ),
            setting(
                "screenshots.embeddingModel",
                None,
                "screenshots.embeddingModelDesc",
                vstack(widgets::Space::S, model)
                    .alignment(HorizontalAlignment::Leading)
                    .fill_width(),
            ),
            apply_bar(m.config.dirty),
        ],
    )
}

/// The OCR engine (Apple Vision only on macOS).
fn ocr(m: &Model, cfg: &Value) -> El {
    let engine = cfg.get("ocr_engine").and_then(Value::as_str).unwrap_or("ocrs");
    let mut engines = vec![("ocrs", t("screenshots.ocrEngineOcrs"))];
    if m.mac {
        engines.insert(0, ("apple-vision", t("screenshots.ocrEngineAppleVision")));
    }
    let selected = engines.iter().position(|(v, _)| *v == engine);
    let engines = choices_el(
        engines
            .into_iter()
            .map(|(v, l)| (l, msg(Msg::Set("ocr_engine", json!(v)))))
            .collect(),
        selected,
    );
    inset_group(
        t("screenshots.ocrTitle"),
        [
            setting("screenshots.ocrEngineSelect", None, "screenshots.ocrDesc", engines),
            apply_bar(m.config.dirty),
        ],
    )
}

/// What is embedded, and re-embedding.
fn reembed(m: &Model) -> El {
    let mut c = vec![muted_el(t("screenshots.reembedDesc"))];
    if let Some(e) = &m.estimate {
        let n = |k: &str| e.get(k).and_then(Value::as_i64).unwrap_or(0);
        let total = n("total");
        c.push(row_el(
            &t("screenshots.embeddedCount"),
            &(total - n("unembedded")).max(0).to_string(),
        ));
        c.push(row_el(&t("screenshots.unembeddedCount"), &n("unembedded").to_string()));
        c.push(row_el(&t("screenshots.staleCount"), &n("stale").to_string()));
        if n("eta_secs") > 0 {
            c.push(row_el(
                &t("screenshots.estimate"),
                &crate::format::elapsed(n("eta_secs") as u64),
            ));
        }
    }
    let label = t(if m.reembedding {
        "screenshots.reembedding"
    } else {
        "screenshots.reembedBtn"
    });
    c.push(
        button(label, act(msg(Msg::Reembed)))
            .button_style(ButtonKind::Primary)
            .disabled(m.reembedding),
    );
    inset_group(t("screenshots.reembed"), c)
}

/// The pipeline, as it runs (polled while the tab is open).
fn pipeline(m: &Model) -> El {
    let perf = match &m.metrics {
        None => vec![widgets::loading_el()],
        Some(mt) => {
            let f = |k: &str| mt.get(k).and_then(Value::as_f64);
            let n = |k: &str| mt.get(k).and_then(Value::as_i64).unwrap_or(0);
            let rows = [
                (t("screenshots.perfWindowCapture"), ms(f("capture_us"))),
                (t("screenshots.perfOcr"), ms(f("ocr_us"))),
                (t("screenshots.perfResize"), ms(f("resize_us"))),
                (t("screenshots.perfSave"), ms(f("save_us"))),
                (t("screenshots.perfIterTotal"), ms(f("capture_total_us"))),
                (t("screenshots.perfVisionEmbed"), ms(f("vision_embed_us"))),
                (t("screenshots.perfTextEmbed"), ms(f("text_embed_us"))),
                (t("screenshots.perfQueue"), n("queue_depth").to_string()),
                (
                    t("screenshots.perfDrops"),
                    format!(
                        "{} · {} {}",
                        n("drops"),
                        n("capture_errors") + n("embed_errors"),
                        t("screenshots.perfErrors")
                    ),
                ),
                (
                    t("screenshots.perfBackoff"),
                    format!("×{}", f("backoff_multiplier").unwrap_or(1.0)),
                ),
            ];
            let mut out: Vec<El> = rows.iter().map(|(l, v)| row_el(l, v)).collect();
            if n("drops") > 0 {
                out.push(muted_el(t("screenshots.perfDropsHint")));
            }
            out
        }
    };
    inset_group(t("screenshots.perfTitle"), perf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded() -> State {
        State {
            config: TabData {
                value: Some(json!({ "enabled": false, "interval_secs": 5, "quality": 60, "future": 1 })),
                dirty: false,
            },
            ..State::default()
        }
    }

    #[test]
    fn a_switch_saves_at_once_with_the_whole_config() {
        let mut s = loaded();
        let sent = s.update(Msg::Switch("enabled"));
        let [Request::Call { path, body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(path, PATH);
        assert_eq!(body["enabled"], true);
        assert_eq!(body["future"], 1, "unknown fields go back as they came");
    }

    #[test]
    fn ranges_wait_for_apply_and_stop_at_their_ends() {
        let mut s = loaded();
        assert!(s.update(Msg::Set("interval_secs", json!(10))).is_empty());
        assert_eq!(s.update(Msg::Apply).len(), 1);
        assert_eq!(widgets::step(5, 5, 5, 60), (None, Some(10)));
        assert_eq!(widgets::step(1536, 32, 224, 1536), (Some(1504), None));
    }

    #[test]
    fn a_model_change_offers_to_re_embed_and_re_embedding_runs_once() {
        let mut s = loaded();
        s.receive(
            &[Fetched::Called {
                tag: SAVED,
                response: json!({ "model_changed": true, "stale_count": 42 }),
            }],
            None,
        );
        assert_eq!(s.model_changed, Some(42));
        let sent = s.update(Msg::Reembed);
        assert!(matches!(&sent[..], [Request::Call { path, .. }] if path.ends_with("/rebuild-embeddings")));
        assert!(crate::daemon::action_timeout("/v1/settings/screenshot/rebuild-embeddings").as_secs() >= 600);
        assert!(s.update(Msg::Reembed).is_empty(), "not twice at once");
        s.receive(&[], Some("/v1/settings/screenshot/rebuild-embeddings: HTTP 500"));
        assert!(!s.reembedding);
    }
}

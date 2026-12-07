// SPDX-License-Identifier: GPL-3.0-only
//! Settings → UMAP: the projection's backend, precision and parameters,
//! chosen from the web tab's presets and saved with Apply (saving clears the
//! projection cache when a result-changing parameter moved). A port of
//! UmapTab.svelte.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::view::{button, hstack, inset_group};

use super::{Msg as SettingsMsg, TabData};
use crate::daemon::Request;
use crate::i18n::t;
use crate::pages::Action;
use crate::widgets::{self, El, act, choices_el, setting_el};

pub const PATH: &str = "/v1/settings/umap-config";
pub const TAG: &str = "settings.umap";
pub const BACKENDS_PATH: &str = "/v1/settings/umap-backends";
pub const BACKENDS_TAG: &str = "settings.umap.backends";

const REPULSION: [(&str, f64); 6] = [
    ("0.5 — subtle", 0.5),
    ("1.0 — standard", 1.0),
    ("2.0 — strong", 2.0),
    ("3.0 — aggressive", 3.0),
    ("5.0 — extreme", 5.0),
    ("8.0 — maximum", 8.0),
];
const NEG_SAMPLES: [i64; 6] = [3, 5, 10, 15, 25, 30];
const EPOCHS: [i64; 5] = [100, 200, 500, 800, 1500];
const NEIGHBORS: [i64; 5] = [5, 10, 15, 25, 50];
const TIMEOUTS: [i64; 5] = [30, 60, 120, 300, 600];
const COOLDOWNS: [i64; 6] = [0, 500, 1000, 2000, 5000, 10000];

/// The web tab's defaults (Reset to defaults).
pub fn defaults() -> Value {
    json!({
        "repulsion_strength": 3.0,
        "neg_sample_rate": 15,
        "timeout_secs": 120,
        "n_epochs": 500,
        "n_neighbors": 15,
        "cooldown_ms": 0,
        "backend": "auto",
        "precision": "f32",
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// A field set to a value (not saved until Apply).
    Set(&'static str, Value),
    Apply,
    Reset,
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::get(PATH, TAG), Request::get(BACKENDS_PATH, BACKENDS_TAG)]
}

pub fn update(data: &mut TabData, msg: &Msg) -> Vec<Request> {
    match msg {
        Msg::Set(key, v) => {
            if let Some(cfg) = data.value.as_mut().and_then(Value::as_object_mut) {
                cfg.insert((*key).into(), v.clone());
                data.dirty = true;
            }
            vec![]
        }
        Msg::Reset => {
            // The defaults over what is there, so fields this build does not
            // know keep their values.
            let mut cfg = data.value.clone().unwrap_or_else(|| json!({}));
            if let (Some(c), Value::Object(d)) = (cfg.as_object_mut(), defaults()) {
                c.extend(d);
            }
            data.value = Some(cfg);
            data.dirty = true;
            update(data, &Msg::Apply)
        }
        Msg::Apply => match &data.value {
            Some(cfg) if data.dirty => {
                data.dirty = false;
                vec![Request::post(PATH, cfg.clone())]
            }
            _ => vec![],
        },
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Umap(m))
}

fn set(key: &'static str, v: Value) -> Action {
    msg(Msg::Set(key, v))
}

/// A choice of numbers for `key`, with how each reads.
fn number_choices(cfg: &Value, key: &'static str, options: &[i64], show: fn(i64) -> String) -> El {
    let now = cfg.get(key).and_then(Value::as_i64);
    let selected = options.iter().position(|o| Some(*o) == now);
    choices_el(
        options.iter().map(|&o| (show(o), set(key, json!(o)))).collect(),
        selected,
    )
}

pub fn view(data: &TabData, backends: Option<&Value>) -> Vec<El> {
    let Some(cfg) = &data.value else {
        return vec![widgets::loading_el()];
    };
    let s = |k: &str| cfg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let backend = s("backend");

    // Apply / reset, and whether there is something to apply.
    let bar = hstack(
        widgets::Space::S,
        [
            threers::ui::view::spacer(),
            button(t("umapSettings.resetDefaults"), act(msg(Msg::Reset))).button_style(ButtonKind::Plain),
            button(t("umapSettings.apply"), act(msg(Msg::Apply)))
                .button_style(ButtonKind::Primary)
                .disabled(!data.dirty),
        ],
    )
    .css("flex-wrap: wrap")
    .fill_width();

    // Backend and precision, from what the daemon can run.
    let available: Vec<String> = backends
        .and_then(|b| b.get("available"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let mut names = vec![("Auto".to_string(), "auto".to_string())];
    names.extend(available.iter().map(|b| (b.to_uppercase(), b.clone())));
    let selected = names.iter().position(|(_, v)| *v == backend);
    let backend_choices = choices_el(
        names.into_iter().map(|(l, v)| (l, set("backend", json!(v)))).collect(),
        selected,
    );
    let effective = if backend == "auto" {
        available.first().cloned().unwrap_or_else(|| "gpu".into())
    } else {
        backend.clone()
    };
    let precisions: Vec<String> = backends
        .and_then(|b| b.get("precisions"))
        .and_then(|p| p.get(&effective))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["f32".into()]);
    let selected = precisions.iter().position(|v| *v == s("precision"));
    let precision_choices = choices_el(
        precisions
            .iter()
            .map(|v| (v.to_uppercase(), set("precision", json!(v))))
            .collect(),
        selected,
    );

    let now = cfg.get("repulsion_strength").and_then(Value::as_f64);
    let shown = now.map(|v| crate::format::decimal(v, 1));
    let repulsion = choices_el(
        REPULSION
            .iter()
            .map(|(l, v)| (l.to_string(), set("repulsion_strength", json!(v))))
            .collect(),
        REPULSION.iter().position(|(_, v)| Some(*v) == now),
    );

    let setting =
        |name: &str, value: Option<&str>, desc: &str, control: El| setting_el(&t(name), value, &t(desc), control);
    vec![
        bar,
        inset_group(
            t("umapSettings.backend"),
            [
                setting(
                    "umapSettings.backend",
                    None,
                    "umapSettings.backendDesc",
                    backend_choices,
                ),
                setting(
                    "umapSettings.precision",
                    None,
                    "umapSettings.precisionDesc",
                    precision_choices,
                ),
            ],
        ),
        inset_group(
            t("umapSettings.repulsion"),
            [
                setting(
                    "umapSettings.repulsionStrength",
                    // Said by the choice lit, if it is one of them.
                    shown.as_deref().filter(|_| {
                        !REPULSION
                            .iter()
                            .any(|(_, v)| cfg["repulsion_strength"].as_f64() == Some(*v))
                    }),
                    "umapSettings.repulsionDesc",
                    repulsion,
                ),
                setting(
                    "umapSettings.negSampleRate",
                    None,
                    "umapSettings.negSampleRateDesc",
                    number_choices(cfg, "neg_sample_rate", &NEG_SAMPLES, |v| v.to_string()),
                ),
            ],
        ),
        inset_group(
            t("umapSettings.graphOptimisation"),
            [
                setting(
                    "umapSettings.nNeighbors",
                    None,
                    "umapSettings.nNeighborsDesc",
                    number_choices(cfg, "n_neighbors", &NEIGHBORS, |v| v.to_string()),
                ),
                setting(
                    "umapSettings.nEpochs",
                    None,
                    "umapSettings.nEpochsDesc",
                    number_choices(cfg, "n_epochs", &EPOCHS, |v| v.to_string()),
                ),
            ],
        ),
        inset_group(
            t("umapSettings.safetyPerformance"),
            [
                setting(
                    "umapSettings.timeout",
                    None,
                    "umapSettings.timeoutDesc",
                    number_choices(cfg, "timeout_secs", &TIMEOUTS, |v| format!("{v} s")),
                ),
                setting(
                    "umapSettings.cooldownMs",
                    None,
                    "umapSettings.cooldownMsDesc",
                    number_choices(cfg, "cooldown_ms", &COOLDOWNS, cooldown),
                ),
            ],
        ),
    ]
}

/// As the web tab reads the cooldown: `0 ms`, `500 ms`, `2.0s`.
fn cooldown(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{}s", crate::format::decimal(ms as f64 / 1000.0, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_wait_for_apply_and_send_the_whole_config() {
        let mut d = TabData {
            value: Some(json!({ "repulsion_strength": 3.0, "n_epochs": 500, "backend": "auto", "extra": true })),
            ..TabData::default()
        };
        assert!(
            update(&mut d, &Msg::Apply).is_empty(),
            "nothing changed: nothing to apply"
        );
        assert!(update(&mut d, &Msg::Set("n_epochs", json!(800))).is_empty());
        assert!(d.dirty);
        let sent = update(&mut d, &Msg::Apply);
        assert_eq!(
            sent,
            [Request::post(
                PATH,
                json!({ "repulsion_strength": 3.0, "n_epochs": 800, "backend": "auto", "extra": true })
            )]
        );
        assert!(!d.dirty);
    }

    #[test]
    fn reset_restores_the_defaults_and_keeps_unknown_fields() {
        let mut d = TabData {
            value: Some(json!({ "repulsion_strength": 8.0, "extra": true })),
            ..TabData::default()
        };
        let sent = update(&mut d, &Msg::Reset);
        let [Request::Call { body, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(body["repulsion_strength"], 3.0);
        assert_eq!(body["extra"], true);
        assert_eq!(cooldown(2000), "2.0s");
    }
}

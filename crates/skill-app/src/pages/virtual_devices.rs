// SPDX-License-Identifier: GPL-3.0-only
//! Virtual devices: the daemon's simulated EEG headset — a preset (a Muse's
//! four channels, a 32-channel cap, clean alpha, artefacts, dropouts, one
//! sine), started as an LSL stream and recorded like a real device; then
//! stopped. For trying the app with no hardware. A port of the core of
//! src/routes/virtual-devices; its custom configuration, file playback and
//! signal preview are still the Tauri app's.

use serde_json::{Value, json};
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{HorizontalAlignment, adaptive_grid, button, hstack, inset_group, text, title_bar, vstack};

use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::t;
use crate::pages::Action;
use crate::widgets::{self, El, Tone, act, dot_el, note_el};

const T_RUNNING: &str = "vdev.running";
const STREAM: &str = "SkillVirtualEEG";

/// A preset: its name (an i18n key, or the plain name), its description's
/// key, and the source's configuration (as `skill_lsl::VirtualSourceConfig`).
pub struct Preset {
    pub name: &'static str,
    pub desc: &'static str,
    pub config: fn() -> Value,
}

fn base(channels: u32, rate: u32) -> Value {
    json!({
        "channels": channels, "sample_rate": rate, "template": "good_quality", "quality": "good",
        "amplitude_uv": 50, "noise_uv": 5, "line_noise": "none", "dropout_prob": 0,
    })
}

fn with(mut v: Value, extra: Value) -> Value {
    for (k, x) in extra.as_object().into_iter().flatten() {
        v[k] = x.clone();
    }
    v
}

/// The web page's presets.
pub const PRESETS: [Preset; 7] = [
    Preset {
        name: "Muse S",
        desc: "vdev.presetMuseDesc",
        config: || with(base(4, 256), json!({ "amplitude_uv": 45 })),
    },
    Preset {
        name: "OpenBCI Cyton",
        desc: "vdev.presetCytonDesc",
        config: || {
            with(
                base(8, 256),
                json!({ "quality": "excellent", "amplitude_uv": 60, "noise_uv": 3 }),
            )
        },
    },
    Preset {
        name: "vdev.presetCap32",
        desc: "vdev.presetCap32Desc",
        config: || base(32, 256),
    },
    Preset {
        name: "vdev.presetAlpha",
        desc: "vdev.presetAlphaDesc",
        config: || {
            with(
                base(4, 256),
                json!({ "quality": "excellent", "amplitude_uv": 80, "noise_uv": 2 }),
            )
        },
    },
    Preset {
        name: "vdev.presetArtifact",
        desc: "vdev.presetArtifactDesc",
        config: || {
            with(
                base(8, 256),
                json!({ "template": "bad_quality", "quality": "poor", "noise_uv": 30, "line_noise": "50hz" }),
            )
        },
    },
    Preset {
        name: "vdev.presetDropout",
        desc: "vdev.presetDropoutDesc",
        config: || {
            with(
                base(4, 256),
                json!({ "template": "interruptions", "quality": "fair", "noise_uv": 8, "dropout_prob": 0.3 }),
            )
        },
    },
    Preset {
        name: "vdev.presetMinimal",
        desc: "vdev.presetMinimalDesc",
        config: || with(base(1, 128), json!({ "template": "sine", "noise_uv": 2 })),
    },
];

#[derive(Debug, Default)]
pub struct State {
    pub selected: usize,
    /// The source is running (as the daemon says).
    pub running: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Select(usize),
    Start,
    Stop,
}

fn running_read() -> Fetch {
    Fetch::get("/v1/lsl/virtual-source/running", T_RUNNING)
}

pub fn on_enter() -> Vec<Request> {
    vec![Request::Fetch(running_read())]
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Select(i) => {
                if self.running != Some(true) && i < PRESETS.len() {
                    self.selected = i;
                }
                vec![]
            }
            // The source, then a session recording it, as the web page does.
            Msg::Start => vec![
                Request::post("/v1/lsl/virtual-source/start", (PRESETS[self.selected].config)()),
                Request::post(
                    "/v1/control/start-session",
                    json!({ "target": format!("lsl:{STREAM}") }),
                )
                .then(vec![running_read()]),
            ],
            Msg::Stop => vec![
                Request::post("/v1/control/cancel-session", json!({})),
                Request::post("/v1/lsl/virtual-source/stop", json!({})).then(vec![running_read()]),
            ],
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            if let Fetched::Json { tag: T_RUNNING, value } = f {
                // `{ running }`, or a bare boolean.
                self.running = value["running"].as_bool().or(value.as_bool());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub selected: usize,
    pub running: Option<bool>,
    /// The session, as the daemon reports it: its state and samples.
    pub session: Option<(String, u64)>,
}

pub fn model(s: &State, status: Option<&skill_daemon_common::StatusResponse>) -> Model {
    Model {
        selected: s.selected,
        running: s.running,
        session: status
            .filter(|st| st.device_kind == "lsl" || st.target_name.as_deref() == Some(&format!("lsl:{STREAM}")))
            .map(|st| (st.state.clone(), st.sample_count)),
    }
}

fn msg(m: Msg) -> Action {
    Action::VirtualDevices(m)
}

fn name(key: &str) -> String {
    if key.starts_with("vdev.") {
        t(key)
    } else {
        key.to_string()
    }
}

pub fn view(m: &Model) -> Vec<El> {
    let running = m.running == Some(true);
    // ── Running or not ───────────────────────────────────────────────────
    let line = if running {
        let session = m.session.as_ref().map_or(String::new(), |(state, n)| {
            let n = crate::format::grouped(*n as u64);
            format!(" · {state} · {}: {n}", t("app.dash.samples"))
        });
        format!(
            "{} — {}{session}",
            t("vdev.statusRunning"),
            name(PRESETS[m.selected].name)
        )
    } else if m.running.is_none() {
        t("common.loading")
    } else {
        t("vdev.statusStopped")
    };
    let go = if running {
        button(t("vdev.stopBtn"), act(msg(Msg::Stop)))
    } else {
        button(t("vdev.startBtn"), act(msg(Msg::Start)))
            .button_style(ButtonKind::Primary)
            .disabled(m.running.is_none())
    };
    // ── The presets ──────────────────────────────────────────────────────
    let presets = PRESETS.iter().enumerate().map(|(i, p)| {
        let on = i == m.selected;
        let cfg = (p.config)();
        vstack(
            widgets::Space::XS,
            [
                text(name(p.name)).bold(),
                text(format!("{} ch · {} Hz", cfg["channels"], cfg["sample_rate"]))
                    .css("font-size: 11px")
                    .modify(widgets::accent_text),
                note_el(t(p.desc), Token::SecondaryText),
            ],
        )
        .alignment(HorizontalAlignment::Leading)
        // Chosen while nothing runs.
        .modify(|e| widgets::choice(e, name(p.name), on, (!running).then(|| msg(Msg::Select(i)))))
    });
    vec![
        title_bar(t("vdev.title"), "", []),
        inset_group(
            "",
            [hstack(
                widgets::Space::M,
                [
                    dot_el(if running { Tone::Good } else { Tone::Idle }),
                    text(line).wraps().fill_width().css("min-width: 0"),
                    go,
                ],
            )
            .fill_width()],
        ),
        inset_group(t("vdev.presets"), [adaptive_grid(220.0, widgets::Space::S, presets)]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_sends_the_presets_configuration_then_connects() {
        let mut s = State::default();
        s.update(Msg::Select(4));
        let sent = s.update(Msg::Start);
        let [
            Request::Call { path: p1, body: b1, .. },
            Request::Call { path: p2, body: b2, .. },
        ] = &sent[..]
        else {
            panic!("{sent:?}")
        };
        assert_eq!(p1, "/v1/lsl/virtual-source/start");
        assert_eq!(
            (b1["channels"].as_u64(), b1["template"].as_str()),
            (Some(8), Some("bad_quality"))
        );
        assert_eq!(b1["line_noise"], "50hz");
        assert_eq!(p2, "/v1/control/start-session");
        assert_eq!(b2["target"], "lsl:SkillVirtualEEG");
        s.receive(&[Fetched::Json {
            tag: T_RUNNING,
            value: json!({ "running": true }),
        }]);
        s.update(Msg::Select(0));
        assert_eq!(s.selected, 4, "not switched while running");
    }

    /// Every preset's configuration is one the daemon reads.
    #[test]
    fn every_preset_is_a_valid_source_configuration() {
        for p in &PRESETS {
            let cfg: skill_lsl::VirtualSourceConfig =
                serde_json::from_value((p.config)()).unwrap_or_else(|e| panic!("{}: {e}", p.name));
            assert!(cfg.channels >= 1, "{}", p.name);
        }
    }
}

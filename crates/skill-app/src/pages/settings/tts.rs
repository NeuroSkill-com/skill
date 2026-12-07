// SPDX-License-Identifier: GPL-3.0-only
//! Settings → Voice: the speech engine, its state (load, unload), its voice,
//! a test sentence, and loading at start-up. It drives the daemon's engine
//! (`/v1/tts/*`); the Tauri app's tab drives a second engine of its own, in
//! the Tauri process. A port of TtsTab.svelte; NeuTTS voice cloning (it
//! needs a WAV picked from disk) and the debug-logging switch (a Tauri
//! setting) are still the Tauri app's.

use serde_json::{Value, json};
use threers::ui::binding::Binding;
use threers::ui::components::ButtonKind;
use threers::ui::environment::Token;
use threers::ui::view::{Tint, button, hstack, inset_group, picker_menu, pill, setting_row, text, text_editor};
use threers::ui::{Role, Semantics};

use super::Msg as SettingsMsg;
use crate::daemon::{Fetch, Fetched, Request};
use crate::i18n::{t, tf};
use crate::pages::Action;
use crate::shell::Shell;
use crate::widgets::{self, El, Tone, act, choices_el, dot_el, muted_el, note_el, progress_el, setting_el, toggle_el};

pub const ENGINE_PATH: &str = "/v1/settings/tts-engine";
pub const PRELOAD_PATH: &str = "/v1/settings/tts-preload";
const T_ENGINES: &str = "tts.engines";
const T_ENGINE: &str = "tts.engine";
const T_VOICES: &str = "tts.voices";
const T_PRELOAD: &str = "tts.preload";
const T_SET_ENGINE: &str = "tts.set-engine";

/// Pocket TTS's languages: what the engine calls each, its name in itself,
/// and something to say in it.
const LANGUAGES: [(&str, &str, &str); 7] = [
    ("english_2026-10", "English", "Hello! This is how I sound."),
    ("french", "Français", "Bonjour ! Voici ma voix."),
    ("german", "Deutsch", "Hallo! So klinge ich."),
    ("italian", "Italiano", "Ciao! Ecco la mia voce."),
    ("portuguese", "Português", "Olá! Esta é a minha voz."),
    ("spanish", "Español", "¡Hola! Así sueno yo."),
    ("dutch", "Nederlands", "Hallo! Zo klink ik."),
];

#[derive(Debug)]
pub struct State {
    pub engines: Option<Vec<Value>>,
    pub engine: Option<Value>,
    pub voices: Option<Value>,
    pub preload: Option<bool>,
    /// The sentence the test speaks (bound to its field).
    pub test_text: String,
    pub error: Option<String>,
    /// Every engine listed, not only the one in use.
    pub show_all: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            engines: None,
            engine: None,
            voices: None,
            preload: None,
            test_text: LANGUAGES[0].2.into(),
            error: None,
            show_all: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Engine(String),
    Load,
    Unload,
    Voice(String),
    /// One of [`LANGUAGES`], by the engine's name for it.
    Language(&'static str),
    Speak,
    Preload(bool),
    ShowAll(bool),
}

pub fn on_enter() -> Vec<Request> {
    [
        ("/v1/tts/engines", T_ENGINES),
        (ENGINE_PATH, T_ENGINE),
        ("/v1/tts/voices", T_VOICES),
        (PRELOAD_PATH, T_PRELOAD),
    ]
    .into_iter()
    .map(|(p, t)| Request::Fetch(Fetch::get(p, t)))
    .collect()
}

impl State {
    pub fn update(&mut self, msg: Msg) -> Vec<Request> {
        match msg {
            Msg::Engine(id) => {
                self.error = None;
                // Its own default model and voice, as the web tab picks them.
                let info = self.engines.iter().flatten().find(|e| e["id"] == id.as_str());
                let s = |k: &str| {
                    info.and_then(|e| e.get(k))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                };
                let body = json!({ "engine": id, "model": s("default_model"), "voice": s("default_voice") });
                vec![
                    Request::post(ENGINE_PATH, body)
                        .tagged(T_SET_ENGINE)
                        .then(vec![Fetch::get(ENGINE_PATH, T_ENGINE)]),
                    // Then load it, so the status shows it coming up.
                    Request::post("/v1/tts/init", json!({})).then(vec![Fetch::get("/v1/tts/voices", T_VOICES)]),
                ]
            }
            Msg::Language(id) => {
                self.error = None;
                // The sentence goes with it, unless it is the person's own.
                if LANGUAGES.iter().any(|l| l.2 == self.test_text.trim())
                    && let Some(l) = LANGUAGES.iter().find(|l| l.0 == id)
                {
                    self.test_text = l.2.into();
                }
                let s = |v: Option<&Value>, k: &str| v.and_then(|v| v[k].as_str()).unwrap_or("").to_string();
                // Its own voice too, unless another was chosen.
                let mut voice = s(self.voices.as_ref(), "current");
                if voice == skill_constants::pocket_tts_native_voice(&s(self.engine.as_ref(), "model")) {
                    voice.clear();
                }
                let body = json!({ "engine": s(self.engine.as_ref(), "engine"), "model": id, "voice": voice });
                vec![
                    Request::post(ENGINE_PATH, body)
                        .tagged(T_SET_ENGINE)
                        .then(vec![Fetch::get(ENGINE_PATH, T_ENGINE)]),
                    Request::post("/v1/tts/init", json!({})).then(vec![Fetch::get("/v1/tts/voices", T_VOICES)]),
                ]
            }
            Msg::Load => {
                vec![Request::post("/v1/tts/init", json!({})).then(vec![Fetch::get("/v1/tts/voices", T_VOICES)])]
            }
            Msg::Unload => vec![Request::post("/v1/tts/unload", json!({}))],
            Msg::Voice(v) => vec![
                Request::post("/v1/tts/voice", json!({ "value": v }))
                    .then(vec![Fetch::get("/v1/tts/voices", T_VOICES)]),
            ],
            Msg::Speak => {
                let text = self.test_text.trim().to_string();
                if text.is_empty() {
                    return vec![];
                }
                vec![Request::post("/v1/tts/speak", json!({ "text": text }))]
            }
            Msg::ShowAll(on) => {
                self.show_all = on;
                vec![]
            }
            Msg::Preload(on) => {
                self.preload = Some(on);
                // `{ value }`, as the daemon reads it.
                vec![Request::post(PRELOAD_PATH, json!({ "value": on }))]
            }
        }
    }

    pub fn receive(&mut self, fetched: &[Fetched]) {
        for f in fetched {
            match f {
                Fetched::Json { tag: T_ENGINES, value } => {
                    self.engines = value.get("engines").and_then(Value::as_array).cloned();
                }
                Fetched::Json { tag: T_ENGINE, value } => self.engine = Some(value.clone()),
                Fetched::Json { tag: T_VOICES, value } => self.voices = Some(value.clone()),
                Fetched::Json { tag: T_PRELOAD, value } => self.preload = value.get("value").and_then(Value::as_bool),
                // The engine is refused (unknown, or not in this build): say why.
                Fetched::Called {
                    tag: T_SET_ENGINE,
                    response,
                } if response.get("ok").and_then(Value::as_bool) == Some(false) => {
                    self.error = response.get("error").and_then(Value::as_str).map(str::to_string);
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub engines: Option<Vec<Value>>,
    pub engine: String,
    /// The language in use, when the engine has several.
    pub language: Option<&'static str>,
    pub voices: Vec<String>,
    pub voice: String,
    pub preload: Option<bool>,
    pub status: Option<Value>,
    pub error: Option<String>,
    pub show_all: bool,
}

pub fn model(s: &State, status: Option<&Value>) -> Model {
    let list = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    Model {
        engines: s.engines.clone(),
        engine: s
            .engine
            .as_ref()
            .and_then(|e| e.get("engine"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        language: s
            .engine
            .as_ref()
            .filter(|e| e["engine"] == "pocket-tts")
            .map(|e| LANGUAGES.iter().find(|l| e["model"] == l.0).unwrap_or(&LANGUAGES[0]).0),
        voices: list(s.voices.as_ref().and_then(|v| v.get("voices"))),
        voice: s
            .voices
            .as_ref()
            .and_then(|v| v.get("current"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        preload: s.preload,
        status: status.cloned(),
        error: s.error.clone(),
        show_all: s.show_all,
    }
}

fn msg(m: Msg) -> Action {
    Action::Settings(SettingsMsg::Tts(m))
}

/// A voice's id as a name: `bill_boerst` → `Bill Boerst`.
fn shown_voice(id: &str) -> String {
    id.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn view(m: &Model) -> Vec<El> {
    let mut els = vec![engine_status(m), engines(m)];
    els.extend(voice_section(m));
    els.extend([test_section(m), startup(m)]);
    els
}

/// How far the engine is.
fn engine_status(m: &Model) -> El {
    let st = m.status.as_ref();
    let s = |k: &str| {
        st.and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let n = |k: &str| st.and_then(|v| v.get(k)).and_then(Value::as_u64).unwrap_or(0);
    let phase = m.phase();
    let (tone, label) = match phase {
        "ready" => (Tone::Good, t("ttsTab.statusReady")),
        "step" => (Tone::Warn, t("ttsTab.statusLoading")),
        "error" => (Tone::Bad, t("ttsTab.statusError")),
        "unloaded" => (Tone::Idle, t("ttsTab.statusUnloaded")),
        _ => (Tone::Idle, t("ttsTab.statusIdle")),
    };
    let mut row = vec![
        dot_el(tone),
        text(label).bold(),
        text(s("label")).foreground(Token::SecondaryText).fill_width(),
    ];
    match phase {
        "ready" => row.push(button(t("ttsTab.unloadButton"), act(msg(Msg::Unload)))),
        "step" => {}
        "error" => row.push(button(t("ttsTab.retryButton"), act(msg(Msg::Load))).button_style(ButtonKind::Primary)),
        _ => row.push(button(t("ttsTab.preloadButton"), act(msg(Msg::Load))).button_style(ButtonKind::Primary)),
    }
    let mut status = vec![
        hstack(widgets::Space::S, row)
            .fill_width()
            .semantics(Semantics::new(Role::Status).live()),
    ];
    if phase == "step" && n("total") > 0 {
        status.push(progress_el(n("step") as f32 / n("total") as f32));
    }
    if phase == "error" {
        status.push(widgets::error_el(s("label")));
    }
    // Loaded, yet the last thing it was asked to say failed.
    let unsaid = s("speak_error");
    if !unsaid.is_empty() {
        status.push(widgets::error_el(unsaid));
    }
    if let Some(e) = &m.error {
        status.push(widgets::error_el(e.clone()));
    }
    inset_group(t("ttsTab.statusSection"), status)
}

/// Which engine.
fn engines(m: &Model) -> El {
    let rows = match &m.engines {
        None => vec![widgets::loading_el()],
        Some(engines) => {
            let total = engines.len();
            let mut rows: Vec<El> = engines
                .iter()
                .filter(|e| m.show_all || e.get("id").and_then(Value::as_str) == Some(m.engine.as_str()))
                .map(|e| {
                    let es = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    let id = es("id");
                    let available = e.get("available").and_then(Value::as_bool).unwrap_or(false);
                    let on = id == m.engine;
                    let mut name = text(es("label")).bold().fill_width();
                    let mut row = vec![];
                    let mut tail = vec![];
                    if e.get("experimental").and_then(Value::as_bool) == Some(true) {
                        tail.push(pill(t("app.tts.experimental"), Tint::Warning));
                    }
                    if on {
                        tail.push(pill(t("common.active"), Tint::Accent));
                    } else if available {
                        tail.push(button(t("llm.discovered.useBtn"), act(msg(Msg::Engine(id)))));
                    } else {
                        name = name.opacity(0.5);
                        tail.push(note_el(t("app.tts.notInBuild"), Token::SecondaryText));
                    }
                    row.push(name);
                    row.extend(tail);
                    widgets::choice(hstack(widgets::Space::M, row), es("label"), on, None)
                })
                .collect();
            let label = if m.show_all {
                t("app.showOnlyEngine")
            } else {
                tf("app.showAllEngines", &[("n", &total.to_string())])
            };
            rows.push(button(label, act(msg(Msg::ShowAll(!m.show_all)))).button_style(ButtonKind::Plain));
            rows
        }
    };
    inset_group(t("ttsTab.backendSection"), rows)
}

/// What it speaks, and in whose voice.
fn voice_section(m: &Model) -> Option<El> {
    let mut voice = vec![];
    if let Some(now) = m.language {
        let opts = LANGUAGES
            .iter()
            .map(|(id, name, _)| ((*name).to_string(), msg(Msg::Language(id))))
            .collect();
        voice.push(setting_el(
            &t("settings.language"),
            None,
            &t("app.tts.languageNote"),
            choices_el(opts, LANGUAGES.iter().position(|l| l.0 == now)),
        ));
    }
    if !m.voices.is_empty() {
        let selected = m.voices.iter().position(|v| *v == m.voice);
        let names = m.voices.iter().map(|v| shown_voice(v)).collect();
        let voices = m.voices.clone();
        let menu = picker_menu(
            t("ttsTab.kittenVoiceLabel"),
            names,
            selected,
            move |s: &mut Shell, i| {
                if let Some(v) = voices.get(i) {
                    s.perform(msg(Msg::Voice(v.clone())));
                }
            },
        );
        voice.push(setting_row(t("ttsTab.kittenVoiceLabel"), "", menu));
    }
    (!voice.is_empty()).then(|| inset_group(t("ttsTab.kittenVoiceLabel"), voice))
}

/// A sentence to hear it.
fn test_section(m: &Model) -> El {
    let sentence = Binding::new(
        |s: &Shell| s.settings.tts.test_text.clone(),
        |s: &mut Shell, v| s.settings.tts.test_text = v,
    );
    inset_group(
        t("ttsTab.testSection"),
        [
            muted_el(t("ttsTab.testDesc")),
            text_editor(t("ttsTab.testDesc"), sentence, 2),
            button(t("app.tts.speak"), act(msg(Msg::Speak)))
                .button_style(ButtonKind::Primary)
                .disabled(m.phase() != "ready"),
        ],
    )
}

/// At start-up.
fn startup(m: &Model) -> El {
    let on = m.preload.unwrap_or(true);
    inset_group(
        t("ttsTab.startupSection"),
        [toggle_el(
            &t("ttsTab.preloadOnStartup"),
            &t("ttsTab.preloadOnStartupDesc"),
            on,
            msg(Msg::Preload(!on)),
        )],
    )
}

impl Model {
    /// `ready`, `step`, `error`, `unloaded` or `idle`.
    fn phase(&self) -> &str {
        self.status.as_ref().and_then(|s| s["phase"].as_str()).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_an_engine_saves_it_with_its_defaults_then_loads_it() {
        let mut s = State::default();
        s.receive(&[Fetched::Json {
            tag: T_ENGINES,
            value: json!({ "engines": [{ "id": "piper", "default_model": "en_US-amy", "default_voice": "amy", "available": true }] }),
        }]);
        let sent = s.update(Msg::Engine("piper".into()));
        let [Request::Call { path: p1, body, .. }, Request::Call { path: p2, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(p1, ENGINE_PATH);
        assert_eq!(
            *body,
            json!({ "engine": "piper", "model": "en_US-amy", "voice": "amy" })
        );
        assert_eq!(p2, "/v1/tts/init");
        s.receive(&[Fetched::Called {
            tag: T_SET_ENGINE,
            response: json!({ "ok": false, "error": "TTS engine 'piper' is not available in this build" }),
        }]);
        assert!(s.error.as_deref().unwrap().contains("not available"));
    }

    #[test]
    fn a_language_keeps_the_engine_and_voice_and_brings_its_sentence() {
        let mut s = State::default();
        let engine = |model: &str| Fetched::Json {
            tag: T_ENGINE,
            value: json!({ "engine": "pocket-tts", "model": model }),
        };
        s.receive(&[
            engine(""),
            Fetched::Json {
                tag: T_VOICES,
                value: json!({ "voices": ["alba", "eve"], "current": "eve" }),
            },
        ]);
        assert_eq!(model(&s, None).language, Some("english_2026-10"), "none kept: English");
        let sent = s.update(Msg::Language("french"));
        let [Request::Call { body, .. }, Request::Call { path, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(
            *body,
            json!({ "engine": "pocket-tts", "model": "french", "voice": "eve" })
        );
        assert_eq!(path, "/v1/tts/init");
        assert!(s.test_text.starts_with("Bonjour"));
        // A language's own voice is not carried into another.
        s.receive(&[
            engine("french"),
            Fetched::Json {
                tag: T_VOICES,
                value: json!({ "voices": ["alba", "estelle"], "current": "estelle" }),
            },
        ]);
        let sent = s.update(Msg::Language("italian"));
        let Request::Call { body, .. } = &sent[0] else {
            panic!("{sent:?}")
        };
        assert_eq!(body["voice"], "", "Italian's own");
        s.update(Msg::Language("french"));
        s.receive(&[engine("french")]);
        assert_eq!(model(&s, None).language, Some("french"));
        s.test_text = "my own".into();
        s.update(Msg::Language("german"));
        assert_eq!(s.test_text, "my own");
        // The languages offered are the engine's.
        assert!(LANGUAGES.iter().map(|l| l.0).eq(skill_constants::POCKET_TTS_LANGUAGES));
        s.engine = Some(json!({ "engine": "orpheus", "model": "" }));
        assert_eq!(model(&s, None).language, None);
    }

    #[test]
    fn settings_values_go_as_the_daemon_reads_them() {
        let mut s = State::default();
        assert_eq!(
            s.update(Msg::Preload(false)),
            [Request::post(PRELOAD_PATH, json!({ "value": false }))]
        );
        s.receive(&[Fetched::Json {
            tag: T_PRELOAD,
            value: json!({ "value": true }),
        }]);
        assert_eq!(s.preload, Some(true));
        s.test_text = "   ".into();
        assert!(s.update(Msg::Speak).is_empty(), "nothing to say");
    }
}

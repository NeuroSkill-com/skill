// SPDX-License-Identifier: GPL-3.0-only
//! Chat's per-conversation settings and what it builds from them, as the
//! web page had them: the system prompt (and its personas), the live EEG
//! block put into it, the thinking depth and the sampling parameters (kept
//! with the conversation, `/v1/llm/chat/session-params`), and the prompt
//! templates. No widgets here: the data, and the JSON it becomes.

use serde_json::{Value, json};

/// The system prompt a new conversation starts with.
pub const DEFAULT_PROMPT: &str = "You are a helpful assistant.";

/// Personas for the system prompt: a name's i18n key suffix
/// (`chat.systemPrompt.preset.*`) and the prompt (English, as the model
/// reads it whatever the interface's language).
pub const PRESETS: [(&str, &str); 6] = [
    ("default", DEFAULT_PROMPT),
    (
        "coach",
        "You are a neurofeedback coach specialising in relaxation and stress reduction. Give practical, evidence-based advice grounded in the user's live EEG data. Be encouraging, clear, and concise.",
    ),
    (
        "focus",
        "You are a focus and cognitive-performance coach. Help the user optimise their attention, working memory, and mental endurance using insights from their EEG readings. Offer actionable protocols.",
    ),
    (
        "educator",
        "You are a neuroscience educator. Explain brain-wave patterns and EEG metrics in plain, accessible language. Use analogies freely and avoid unnecessary jargon.",
    ),
    (
        "sleep",
        "You are a sleep and recovery specialist. Interpret the user's EEG data to provide personalised guidance on improving sleep quality, recovery, and circadian regulation.",
    ),
    (
        "mindfulness",
        "You are a mindfulness and meditation guide. Use the user's real-time brainwave data to suggest meditation techniques, breathing exercises, and awareness practices tailored to their current state.",
    ),
];

/// Thinking depths: the key (`chat.think.*`) and the token budget for the
/// model's reasoning (`None`: no limit).
pub const THINKING: [(&str, Option<u32>); 4] = [
    ("minimal", Some(512)),
    ("normal", Some(2048)),
    ("extended", Some(8192)),
    ("unlimited", None),
];

/// Prompt templates by category (`chat.prompts.cat.*`), to fill the box
/// with (English, as the web page had them).
pub const TEMPLATES: [(&str, &[&str]); 5] = [
    (
        "session",
        &[
            "Summarise today's neurofeedback session in plain language",
            "What were the key highlights of my last recording?",
            "Create a brief journal entry based on my session data",
            "How does today's brain activity compare to a yesterday's baseline?",
            "Give me a one-paragraph overview of what happened in my session",
        ],
    ),
    (
        "relax",
        &[
            "I feel tense — what breathing exercise can help right now?",
            "How can I enter a deeper meditative state with neurofeedback?",
            "My stress index is elevated — what should I do?",
            "Guide me through a quick coherence-building exercise",
        ],
    ),
    (
        "education",
        &[
            "Explain what high theta activity means in everyday language",
            "What does elevated beta tell me about my mental state?",
            "Why is frontal alpha asymmetry (FAA) important in neurofeedback?",
            "What is the theta/alpha ratio and why does it matter?",
            "Explain gamma oscillations and when they appear",
            "What does a low alpha peak frequency (APF) indicate?",
            "Describe the difference between delta, theta, alpha, beta, and gamma",
            "What is EEG coherence and what does high coherence mean?",
        ],
    ),
    (
        "focus",
        &[
            "How can I improve my focus score during a session?",
            "What brain state is best for deep, sustained work?",
            "My cognitive load is high — how do I reduce it?",
            "Suggest a neurofeedback protocol to improve attention",
            "What should I do before a session to maximise engagement?",
            "How does heart-rate variability relate to focus?",
        ],
    ),
    (
        "analysis",
        &[
            "Interpret my current FAA score for me",
            "What does my drowsiness level suggest about my mental state?",
            "Analyse my coherence reading and what it means practically",
            "Is my current brain state typical for this time of day?",
            "What do my current beta/alpha and theta/alpha ratios tell me?",
            "Explain what my mood score means in terms of brain activity",
            "What does a high Lempel-Ziv complexity value indicate?",
        ],
    ),
];

/// A sampling parameter, as a whole number (temperature and top-P in
/// hundredths), with its key (`chat.param.*`) and range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Param {
    Temperature,
    MaxTokens,
    TopK,
    TopP,
}

impl Param {
    pub const ALL: [Param; 4] = [Param::Temperature, Param::MaxTokens, Param::TopK, Param::TopP];

    pub fn key(self) -> &'static str {
        match self {
            Param::Temperature => "chat.param.temperature",
            Param::MaxTokens => "chat.param.maxTokens",
            Param::TopK => "chat.param.topK",
            Param::TopP => "chat.param.topP",
        }
    }

    /// (step, min, max), as the web page's sliders had them.
    pub fn range(self) -> (i64, i64, i64) {
        match self {
            Param::Temperature => (5, 0, 200),
            Param::MaxTokens => (64, 64, 8192),
            Param::TopK => (1, 1, 200),
            Param::TopP => (5, 0, 100),
        }
    }

    /// `v` as shown: hundredths as a decimal.
    pub fn shown(self, v: i64) -> String {
        match self {
            Param::Temperature | Param::TopP => crate::format::decimal(v as f64 / 100.0, 2),
            _ => v.to_string(),
        }
    }
}

/// A conversation's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub system_prompt: String,
    /// Put the live EEG brain state into the system prompt.
    pub eeg: bool,
    /// Index into [`THINKING`].
    pub thinking: usize,
    /// Temperature and top-P in hundredths.
    pub temperature: i64,
    pub max_tokens: i64,
    pub top_k: i64,
    pub top_p: i64,
}

impl Default for Settings {
    /// The web page's defaults.
    fn default() -> Self {
        Self {
            system_prompt: DEFAULT_PROMPT.into(),
            eeg: true,
            thinking: 0,
            temperature: 0,
            max_tokens: 2048,
            top_k: 40,
            top_p: 90,
        }
    }
}

impl Settings {
    pub fn get(&self, p: Param) -> i64 {
        match p {
            Param::Temperature => self.temperature,
            Param::MaxTokens => self.max_tokens,
            Param::TopK => self.top_k,
            Param::TopP => self.top_p,
        }
    }

    pub fn set(&mut self, p: Param, v: i64) {
        let (_, min, max) = p.range();
        let v = v.clamp(min, max);
        match p {
            Param::Temperature => self.temperature = v,
            Param::MaxTokens => self.max_tokens = v,
            Param::TopK => self.top_k = v,
            Param::TopP => self.top_p = v,
        }
    }

    /// As the conversation keeps them: the web page's fields (so either
    /// reads the other's), and the system prompt and EEG choice with them.
    pub fn to_json(&self) -> String {
        json!({
            "temperature": self.temperature as f64 / 100.0,
            "maxTokens": self.max_tokens,
            "topK": self.top_k,
            "topP": self.top_p as f64 / 100.0,
            "thinkingLevel": THINKING[self.thinking.min(THINKING.len() - 1)].0,
            "systemPrompt": self.system_prompt,
            "eegContext": self.eeg,
        })
        .to_string()
    }

    /// From what the conversation kept; what is missing keeps the default.
    pub fn from_json(text: &str) -> Self {
        let mut s = Self::default();
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return s;
        };
        let hundredths = |x: &Value| x.as_f64().map(|f| (f * 100.0).round() as i64);
        if let Some(x) = hundredths(&v["temperature"]) {
            s.set(Param::Temperature, x);
        }
        if let Some(x) = v["maxTokens"].as_i64() {
            s.set(Param::MaxTokens, x);
        }
        if let Some(x) = v["topK"].as_i64() {
            s.set(Param::TopK, x);
        }
        if let Some(x) = hundredths(&v["topP"]) {
            s.set(Param::TopP, x);
        }
        if let Some(i) = v["thinkingLevel"]
            .as_str()
            .and_then(|k| THINKING.iter().position(|(t, _)| *t == k))
        {
            s.thinking = i;
        }
        if let Some(p) = v["systemPrompt"].as_str() {
            s.system_prompt = p.into();
        }
        if let Some(e) = v["eegContext"].as_bool() {
            s.eeg = e;
        }
        s
    }

    /// The generation parameters for `/v1/llm/chat-completions`.
    pub fn params(&self) -> Value {
        json!({
            "temperature": self.temperature as f64 / 100.0,
            "max_tokens": self.max_tokens,
            "top_k": self.top_k,
            "top_p": self.top_p as f64 / 100.0,
            "thinking_budget": THINKING[self.thinking.min(THINKING.len() - 1)].1,
        })
    }
}

/// The live brain state as a block for the system prompt (the web page's
/// `buildEegBlock`), from a `latest-bands` snapshot.
pub fn eeg_block(b: &Value) -> Option<String> {
    let channels = b["channels"].as_array().filter(|c| !c.is_empty())?;
    let n = channels.len() as f64;
    let avg = |k: &str| channels.iter().filter_map(|c| c[k].as_f64()).sum::<f64>() / n;
    let f = |k: &str| b[k].as_f64().unwrap_or(0.0);
    let pct = |v: f64| format!("{:.0}%", v * 100.0);
    let dominant = channels[0]["dominant"].as_str().unwrap_or("—");
    let faa = f("faa");
    let mut lines = vec![
        "--- Live EEG Brain State (auto-updated) ---".to_string(),
        format!("Signal quality (SNR): {:.1} dB | Dominant band: {dominant}", f("snr")),
        format!(
            "Relative band powers: δ={} θ={} α={} β={} γ={}",
            pct(avg("rel_delta")),
            pct(avg("rel_theta")),
            pct(avg("rel_alpha")),
            pct(avg("rel_beta")),
            pct(avg("rel_gamma"))
        ),
        format!(
            "Mood: {:.0}/100 | FAA (approach): {}{faa:.2}",
            f("mood"),
            if faa >= 0.0 { "+" } else { "" }
        ),
        format!(
            "TAR (θ/α — drowsiness): {:.1} | BAR (β/α — focus/stress): {:.1}",
            f("tar"),
            f("bar")
        ),
        format!(
            "Coherence (α sync): {:.0}% | Consciousness: wakefulness={:.0} integration={:.0}",
            f("coherence") * 100.0,
            f("consciousness_wakefulness"),
            f("consciousness_integration")
        ),
    ];
    for (key, label) in [
        ("meditation", "Meditation"),
        ("cognitive_load", "Cognitive load"),
        ("drowsiness", "Drowsiness"),
    ] {
        if let Some(v) = b[key].as_f64() {
            lines.push(format!("{label}: {v:.0}/100"));
        }
    }
    if let Some(hr) = b["hr"].as_f64() {
        let hrv = b["rmssd"]
            .as_f64()
            .map_or(String::new(), |r| format!(" | HRV (RMSSD): {r:.1} ms"));
        lines.push(format!("Heart rate: {hr:.0} bpm{hrv}"));
    }
    if let Some(v) = b["stress_index"].as_f64() {
        lines.push(format!("Stress index: {v:.1}"));
    }
    if let Some(v) = b["respiratory_rate"].as_f64() {
        lines.push(format!("Respiratory rate: {v:.1} breaths/min"));
    }
    lines.push("--- End EEG State ---".into());
    Some(lines.join("\n"))
}

/// An answer as it is spoken: its Markdown marks taken away.
pub fn speakable(markdown: &str) -> String {
    let text: String = markdown
        .chars()
        .filter(|c| !matches!(c, '*' | '#' | '`' | '_' | '>'))
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An image file as a data URL (`data:image/png;base64,…`), for a message;
/// `None` for a file that is not an image this sends, or too big (10 MB).
pub fn image_data_url(path: &std::path::Path) -> Option<String> {
    use base64::Engine;
    let mime = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    let bytes = std::fs::read(path).ok().filter(|b| b.len() <= 10 * 1024 * 1024)?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kept and read back; the web page's own fields read too.
    #[test]
    fn settings_round_trip_and_read_the_web_pages() {
        let mut s = Settings::default();
        s.set(Param::Temperature, 75);
        s.thinking = 2;
        s.eeg = false;
        s.system_prompt = PRESETS[1].1.into();
        assert_eq!(Settings::from_json(&s.to_json()), s);
        let web = Settings::from_json(
            r#"{"temperature":0.3,"maxTokens":1024,"topK":20,"topP":0.5,"thinkingLevel":"unlimited"}"#,
        );
        assert_eq!(
            (web.temperature, web.max_tokens, web.top_k, web.top_p),
            (30, 1024, 20, 50)
        );
        assert_eq!(web.system_prompt, DEFAULT_PROMPT, "not kept: the default");
        assert_eq!(web.params()["thinking_budget"], Value::Null);
        s.set(Param::MaxTokens, 1_000_000);
        assert_eq!(s.max_tokens, 8192, "held in range");
    }

    #[test]
    fn the_eeg_block_and_what_is_spoken() {
        let b = json!({
            "channels": [{ "rel_alpha": 0.4, "rel_beta": 0.2, "dominant": "Alpha" }, { "rel_alpha": 0.2, "rel_beta": 0.2 }],
            "snr": 12.34, "mood": 61.0, "faa": 0.123, "hr": 62.0, "rmssd": 41.25,
        });
        let block = eeg_block(&b).unwrap();
        assert!(
            block.contains("α=30%") && block.contains("Dominant band: Alpha"),
            "{block}"
        );
        assert!(
            block.contains("FAA (approach): +0.12") && block.contains("HRV (RMSSD): 41.2 ms"),
            "{block}"
        );
        assert!(eeg_block(&json!({ "channels": [] })).is_none());
        assert_eq!(
            speakable("**Breathe** in, `4` counts.\n# Then out"),
            "Breathe in, 4 counts. Then out"
        );
        assert!(image_data_url(std::path::Path::new("notes.txt")).is_none());
    }
}

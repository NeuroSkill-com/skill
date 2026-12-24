// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
/** English "tts" namespace — reference translation. */
const tts: Record<string, string> = {
  "ttsTab.backendSection": "Voice Engine",
  "ttsTab.backendKitten": "KittenTTS",
  "ttsTab.backendKittenTag": "ONNX · English · ~30 MB",
  "ttsTab.backendKittenDesc": "Compact ONNX model, fast on any CPU, English only.",
  "ttsTab.backendNeutts": "NeuTTS",
  "ttsTab.backendNeuttsTag": "GGUF · Voice cloning · Multilingual",
  "ttsTab.backendNeuttsDesc":
    "GGUF LLM backbone with NeuCodec decoder. Clone any voice; supports English, German, French, Spanish.",
  "ttsTab.statusSection": "Engine Status",
  "ttsTab.statusReady": "Ready",
  "ttsTab.statusLoading": "Loading…",
  "ttsTab.statusIdle": "Idle",
  "ttsTab.statusUnloaded": "Unloaded",
  "ttsTab.statusError": "Failed",
  "ttsTab.preloadButton": "Preload",
  "ttsTab.retryButton": "Retry",
  "ttsTab.unloadButton": "Unload",
  "ttsTab.errorTitle": "Load error",
  "ttsTab.preloadOnStartup": "Preload engine on startup",
  "ttsTab.preloadOnStartupDesc": "Warms up the active engine in the background when the app launches",
  "ttsTab.requirements": "Requires espeak-ng on PATH",
  "ttsTab.requirementsDesc": "macOS: brew install espeak-ng · Ubuntu: apt install espeak-ng",
  "ttsTab.kittenConfigSection": "KittenTTS Settings",
  "ttsTab.kittenVoiceLabel": "Voice",
  "ttsTab.kittenModelInfo": "KittenML/kitten-tts-mini-0.8 · 24 kHz · ~30 MB",
  "ttsTab.neuttsConfigSection": "NeuTTS Settings",
  "ttsTab.neuttsModelLabel": "Backbone model",
  "ttsTab.neuttsModelDesc": "Smaller GGUF = faster; larger = more natural. Q4 is recommended for most systems.",
  "ttsTab.neuttsVoiceSection": "Reference Voice",
  "ttsTab.neuttsVoiceDesc": "Pick a preset voice or supply your own WAV clip for voice cloning.",
  "ttsTab.neuttsPresetLabel": "Preset voices",
  "ttsTab.neuttsCustomOption": "Custom WAV…",
  "ttsTab.neuttsRefWavLabel": "Reference WAV",
  "ttsTab.neuttsRefWavNone": "No file selected",
  "ttsTab.neuttsRefWavBrowse": "Browse…",
  "ttsTab.neuttsRefTextLabel": "Transcript",
  "ttsTab.neuttsRefTextPlaceholder": "Type exactly what is said in the WAV clip",
  "ttsTab.neuttsSaveButton": "Save",
  "ttsTab.neuttsSaved": "Saved",
  "ttsTab.voiceJo": "Jo",
  "ttsTab.voiceDave": "Dave",
  "ttsTab.voiceGreta": "Greta",
  "ttsTab.voiceJuliette": "Juliette",
  "ttsTab.voiceMateo": "Mateo",
  "ttsTab.voiceCustom": "Custom…",
  "ttsTab.testSection": "Test Voice",
  "ttsTab.testDesc": "Type any text and press Speak to hear the active engine.",
  "ttsTab.startupSection": "Startup",
  "ttsTab.loggingSection": "Debug Logging",
  "ttsTab.loggingLabel": "TTS synthesis logging",
  "ttsTab.loggingDesc": "Write synthesis events (text, sample count, latency) to the log file.",
  "ttsTab.apiSection": "API",
  "ttsTab.apiDesc": "Trigger speech from any script or tool via the WebSocket or HTTP API:",
  "ttsTab.apiExampleWs": 'WebSocket:  {"command":"say","text":"Eyes closed."}',
  "ttsTab.apiExampleHttp": 'HTTP (curl): POST /say  body: {"text":"Eyes closed."}',

  "helpTts.overviewTitle": "On-device Voice Guidance (TTS)",
  "helpTts.overviewBody":
    "NeuroSkill™ includes a fully on-device English text-to-speech engine. It announces calibration phases aloud (action labels, breaks, completion) and can be triggered remotely from any script via the WebSocket or HTTP API. All synthesis runs locally — no internet is needed after the ~30 MB model is downloaded once.",
  "helpTts.howItWorksTitle": "How It Works",
  "helpTts.howItWorksBody":
    "Text preprocessing → sentence chunking (≤400 chars) → phonemisation via libespeak-ng (C library, in-process, en-us voice) → tokenisation (IPA → integer IDs) → ONNX inference (KittenTTS model: input_ids + style + speed → f32 waveform) → 1 s silence pad → rodio plays on the system default audio output.",
  "helpTts.modelTitle": "Model",
  "helpTts.modelBody":
    "KittenML/kitten-tts-mini-0.8 from HuggingFace Hub. Voice: Jasper (English en-us). Sample rate: 24 000 Hz mono float32. Quantised INT8 ONNX — CPU-only, no GPU required. Cached in ~/.cache/huggingface/hub/ after first download.",
  "helpTts.requirementsTitle": "Requirements",
  "helpTts.requirementsBody":
    "espeak-ng must be installed and on PATH — it provides in-process IPA phonemisation (linked as a C library, not spawned as a subprocess). macOS: brew install espeak-ng. Ubuntu/Debian: apt install libespeak-ng-dev. Alpine: apk add espeak-ng-dev. Fedora: dnf install espeak-ng-devel.",
  "helpTts.calibrationTitle": "Calibration Integration",
  "helpTts.calibrationBody":
    "When a calibration session starts the engine is pre-warmed in the background (downloading the model if needed). At each phase the calibration window calls tts_speak with the action label, break announcement, completion message, or cancellation notice. Speech never blocks calibration — all TTS calls are fire-and-forget.",
  "helpTts.apiTitle": "API — say command",
  "helpTts.apiBody":
    'Trigger speech from any external script, automation tool, or LLM agent. The command returns immediately while audio plays. WebSocket: {"command":"say","text":"your message"}. HTTP: POST /say with body {"text":"your message"}. CLI (curl): curl -X POST http://localhost:<port>/say -d \'{"text":"hello"}\' -H \'Content-Type: application/json\'.',
  "helpTts.loggingTitle": "Debug Logging",
  "helpTts.loggingBody":
    "Enable TTS synthesis logging in Settings → Voice to write events (spoken text, sample count, inference latency) to the NeuroSkill™ log file. Useful for measuring latency and diagnosing issues.",
  "helpTts.testTitle": "Test It Here",
  "helpTts.testBody": "Use the widget below to test the TTS engine directly from this help window.",
};

export default tts;

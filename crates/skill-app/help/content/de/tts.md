# Sprache auf dem Gerät (TTS + ASR)

## Überblick
NeuroSkill™ spricht und hört vollständig auf dem Gerät. **Sprachausgabe (TTS)** sagt Kalibrierungsphasen an und lässt sich aus Skripten oder dem Chat auslösen. **Spracherkennung (ASR)** steuert das Chat-Mikrofon (durchgehend oder per Push-to-Talk). Nach dem ersten Modell-Download laufen Synthese und Transkription lokal — ohne Umweg über die Cloud.

## Engines wählen
Öffne **Einstellungen → Stimme** oder die Sprachbereiche unter **LLM / Chat**. Die Engine-Chips stammen aus dem Katalog des Daemons (`/v1/tts/engines`, `/v1/asr/engines`), der jedes Backend abbildet, das Skill aus rlx-models einbindet.

- **TTS** — Pocket TTS (Standard, eine kleine RLX-native Stimme in sieben Sprachen), NeuTTS, RLX-TTS, Qwen3-TTS, Kyutai-TTS und viele experimentelle Hub-Engines (Orpheus, Voxtral-TTS, MetaVoice, Sesame, …). Mit **exp** markierte Chips laden unter Umständen große Checkpoints; **bundle**-Engines brauchen einmalig einen lokalen Export (Inflect-Nano). Engines, die in diesem Build fehlen, sind ausgegraut.
- **ASR** — Whisper (Standard), Qwen3-ASR, Voxtral, FunASR (**SenseVoice** als Standard; Paraformer-zh optional), Nemotron-ASR und RLX-ASR. Beim ersten Einsatz werden die Hub-Gewichte automatisch geladen; der Chat zeigt den Fortschritt an.

## So funktioniert TTS
Textvorverarbeitung → Aufteilung in Sätze → engine-spezifische Phonemisierung / Tokenizer → lokale Inferenz → Wiedergabe über die Standardausgabe des Systems. Pocket TTS braucht keine Phonemisierung; eine Sprache hat etwa 220 MB, jede Stimme etwa 6 MB. Größere RLX-Engines laden HuggingFace-Pakete (`.rlx` / `.rlxp` / GGUF) nach `~/.skill/models/`.

## So funktioniert ASR
Mikrofonaufnahme (cpal) → Segmentierung mit Silero VAD → gewähltes ASR-Backend → Transkript-Ereignisse über den WebSocket des Daemons. Im Sprachschleifen-Modus schickt der Daemon das Transkript an das LLM und spricht die Antwort.

## API — Befehl „say“
Löse Sprache aus jedem externen Skript oder Agenten aus. WebSocket: `{"command":"say","text":"deine Nachricht"}`. HTTP: `POST /say` mit `{"text":"deine Nachricht"}`.

## Fehlersuche
Aktiviere das TTS-Protokoll unter Einstellungen → Stimme. Um eine Engine zu hören, gib unter **Einstellungen → Stimme** einen Satz ein und drücke **Sprechen**.

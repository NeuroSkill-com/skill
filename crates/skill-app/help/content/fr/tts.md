# Voix sur l’appareil (TTS + ASR)

## Présentation
NeuroSkill™ parle et écoute entièrement sur l’appareil. La **synthèse vocale (TTS)** annonce les phases de calibration et peut être déclenchée depuis des scripts ou le chat. La **reconnaissance vocale (ASR)** alimente le micro du chat (en continu ou en appuyant pour parler). Après le premier téléchargement du modèle, la synthèse et la transcription se font en local — sans passer par le cloud.

## Choisir les moteurs
Ouvrez **Paramètres → Voix** ou les sections voix de **LLM / Chat**. Les pastilles de moteur viennent du catalogue du daemon (`/v1/tts/engines`, `/v1/asr/engines`), qui reflète chaque backend que Skill intègre depuis rlx-models.

- **TTS** — Pocket TTS (par défaut, petite voix native RLX en sept langues), NeuTTS, RLX-TTS, Qwen3-TTS, Kyutai-TTS et de nombreux moteurs expérimentaux du Hub (Orpheus, Voxtral-TTS, MetaVoice, Sesame, …). Les pastilles **exp** peuvent télécharger de gros checkpoints ; les moteurs **bundle** demandent un export local unique (Inflect-Nano). Les moteurs absents de cette version sont grisés.
- **ASR** — Whisper (par défaut), Qwen3-ASR, Voxtral, FunASR (**SenseVoice** par défaut ; Paraformer-zh en option), Nemotron-ASR et RLX-ASR. La première utilisation télécharge automatiquement les poids du Hub ; le chat affiche la progression pendant le chargement.

## Fonctionnement du TTS
Prétraitement du texte → découpage en phrases → phonémisation / tokenizer propre au moteur → inférence locale → lecture sur la sortie par défaut du système. Pocket TTS n'a pas besoin de phonémisation ; une langue pèse environ 220 Mo et chaque voix environ 6 Mo. Les moteurs RLX plus gros téléchargent des paquets HuggingFace (`.rlx` / `.rlxp` / GGUF) dans `~/.skill/models/`.

## Fonctionnement de l’ASR
Capture du micro (cpal) → segmentation Silero VAD → backend ASR choisi → événements de transcription sur le WebSocket du daemon. En mode boucle vocale, le daemon envoie la transcription au LLM et prononce la réponse.

## API — commande say
Déclenchez la parole depuis n’importe quel script ou agent externe. WebSocket : `{"command":"say","text":"votre message"}`. HTTP : `POST /say` avec `{"text":"votre message"}`.

## Débogage
Activez le journal TTS dans Paramètres → Voix. Pour écouter un moteur, saisissez une phrase dans **Paramètres → Voix** et appuyez sur **Parler**.

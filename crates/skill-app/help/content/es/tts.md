# Voz en el dispositivo (TTS + ASR)

## Resumen
NeuroSkill™ habla y escucha completamente en el dispositivo. La **síntesis de voz (TTS)** anuncia las fases de calibración y puede activarse desde scripts o el chat. El **reconocimiento de voz (ASR)** impulsa el micrófono del chat (continuo o pulsar para hablar). Tras la primera descarga del modelo, la síntesis y la transcripción se hacen en local, sin pasar por la nube.

## Elegir motores
Abre **Configuración → Voz** o las secciones de voz de **LLM / Chat**. Los botones de motor vienen del catálogo del daemon (`/v1/tts/engines`, `/v1/asr/engines`), que refleja cada backend que Skill integra desde rlx-models.

- **TTS** — Pocket TTS (predeterminado, una voz pequeña nativa de RLX en siete idiomas), NeuTTS, RLX-TTS, Qwen3-TTS, Kyutai-TTS y muchos motores experimentales del Hub (Orpheus, Voxtral-TTS, MetaVoice, Sesame, …). Los marcados con **exp** pueden descargar checkpoints grandes; los motores **bundle** necesitan una exportación local única (Inflect-Nano). Los motores que no están en esta versión aparecen en gris.
- **ASR** — Whisper (predeterminado), Qwen3-ASR, Voxtral, FunASR (**SenseVoice** por defecto; Paraformer-zh opcional), Nemotron-ASR y RLX-ASR. El primer uso descarga automáticamente los pesos del Hub; el chat muestra el progreso mientras carga.

## Cómo funciona el TTS
Preprocesado del texto → división en frases → fonemización / tokenizador propio del motor → inferencia local → reproducción en la salida predeterminada del sistema. Pocket TTS no necesita fonemización; un idioma ocupa unos 220 MB y cada voz unos 6 MB. Los motores RLX más grandes descargan paquetes de HuggingFace (`.rlx` / `.rlxp` / GGUF) en `~/.skill/models/`.

## Cómo funciona el ASR
Captura del micrófono (cpal) → segmentación con Silero VAD → backend de ASR elegido → eventos de transcripción en el WebSocket del daemon. En el modo de bucle de voz, el daemon envía la transcripción al LLM y pronuncia la respuesta.

## API — comando say
Activa la voz desde cualquier script o agente externo. WebSocket: `{"command":"say","text":"tu mensaje"}`. HTTP: `POST /say` con `{"text":"tu mensaje"}`.

## Depuración
Activa el registro de TTS en Configuración → Voz. Para oír un motor, escribe una frase en **Configuración → Voz** y pulsa **Hablar**.

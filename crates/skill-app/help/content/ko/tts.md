# 기기 내 음성(TTS + ASR)

## 개요
NeuroSkill™은 말하기와 듣기를 모두 기기에서 처리합니다. **음성 합성(TTS)** 은 보정 단계를 알려 주며 스크립트나 채팅에서 실행할 수 있습니다. **음성 인식(ASR)** 은 채팅 마이크(연속 또는 눌러서 말하기)를 담당합니다. 처음 모델을 내려받은 뒤에는 합성과 받아쓰기가 로컬에서 실행되며 클라우드를 거치지 않습니다.

## 엔진 선택
**설정 → 음성** 또는 **LLM / 채팅** 의 음성 섹션을 엽니다. 엔진 버튼은 데몬 카탈로그(`/v1/tts/engines`, `/v1/asr/engines`)에서 오며, Skill이 rlx-models에서 연결하는 모든 백엔드를 보여 줍니다.

- **TTS** — Pocket TTS(기본, 7개 언어의 작은 RLX 네이티브 음성), NeuTTS, RLX-TTS, Qwen3-TTS, Kyutai-TTS, 그리고 여러 실험적 Hub 엔진(Orpheus, Voxtral-TTS, MetaVoice, Sesame 등). **exp** 표시가 있는 엔진은 큰 체크포인트를 내려받을 수 있고, **bundle** 엔진은 한 번 로컬 내보내기가 필요합니다(Inflect-Nano). 이 빌드에 없는 엔진은 회색으로 표시됩니다.
- **ASR** — Whisper(기본), Qwen3-ASR, Voxtral, FunASR(기본 **SenseVoice**, Paraformer-zh 선택), Nemotron-ASR, RLX-ASR. 처음 사용할 때 Hub 가중치를 자동으로 내려받으며, 불러오는 동안 채팅에 진행률이 표시됩니다.

## TTS 작동 방식
텍스트 전처리 → 문장 단위 분할 → 엔진별 음소 변환 / 토크나이저 → 로컬 추론 → 시스템 기본 출력으로 재생. Pocket TTS는 음소 변환이 필요 없으며, 언어 하나는 약 220 MB, 음성 하나는 약 6 MB입니다. 더 큰 RLX 엔진은 HuggingFace 팩(`.rlx` / `.rlxp` / GGUF)을 `~/.skill/models/`에 받습니다.

## ASR 작동 방식
마이크 입력(cpal) → Silero VAD 분할 → 선택한 ASR 백엔드 → 데몬 WebSocket의 받아쓰기 이벤트. 음성 루프 모드에서는 데몬이 받아쓴 내용을 LLM에 보내고 답을 읽어 줍니다.

## API — say 명령
외부 스크립트나 에이전트에서 음성을 실행할 수 있습니다. WebSocket: `{"command":"say","text":"메시지"}`. HTTP: `POST /say`에 `{"text":"메시지"}`.

## 디버그
설정 → 음성에서 TTS 로그를 켭니다. 엔진 소리를 들으려면 **설정 → 음성** 에서 문장을 입력하고 **말하기** 를 누르세요.

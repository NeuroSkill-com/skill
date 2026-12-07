# 设备端语音（TTS + ASR）

## 概述
NeuroSkill™ 的说和听都完全在设备上完成。**语音合成（TTS）** 会播报校准的各个阶段，也可以从脚本或聊天中触发。**语音识别（ASR）** 驱动聊天麦克风（连续或按住说话）。首次下载模型后，合成与转写都在本地运行——无需经过云端。

## 选择引擎
打开 **设置 → 语音** 或 **LLM / 聊天** 的语音部分。引擎按钮来自守护进程的目录（`/v1/tts/engines`、`/v1/asr/engines`），其中列出 Skill 从 rlx-models 接入的每个后端。

- **TTS** — Pocket TTS（默认，支持七种语言的小型 RLX 原生语音）、NeuTTS、RLX-TTS、Qwen3-TTS、Kyutai-TTS，以及许多实验性的 Hub 引擎（Orpheus、Voxtral-TTS、MetaVoice、Sesame 等）。标有 **exp** 的引擎可能会下载很大的检查点；**bundle** 引擎需要一次性的本地导出（Inflect-Nano）。此版本中没有的引擎显示为灰色。
- **ASR** — Whisper（默认）、Qwen3-ASR、Voxtral、FunASR（默认 **SenseVoice**，可选 Paraformer-zh）、Nemotron-ASR 和 RLX-ASR。首次使用时会自动下载 Hub 权重，加载时聊天中会显示下载进度。

## TTS 的工作方式
文本预处理 → 按句切分 → 引擎专用的音素化 / 分词器 → 本地推理 → 通过系统默认输出播放。Pocket TTS 无需音素化；每种语言约 220 MB，每个声音约 6 MB。较大的 RLX 引擎会把 HuggingFace 包（`.rlx` / `.rlxp` / GGUF）下载到 `~/.skill/models/`。

## ASR 的工作方式
麦克风采集（cpal）→ Silero VAD 分段 → 所选 ASR 后端 → 守护进程 WebSocket 上的转写事件。在语音循环模式下，守护进程把转写结果发给 LLM 并朗读回复。

## API — say 命令
可从任何外部脚本或代理触发语音。WebSocket：`{"command":"say","text":"你的消息"}`。HTTP：`POST /say`，内容为 `{"text":"你的消息"}`。

## 调试
在 设置 → 语音 中启用 TTS 日志。要试听某个引擎，在 **设置 → 语音** 中输入一句话并点击 **朗读**。

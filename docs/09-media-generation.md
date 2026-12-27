# 09 — Media generation

Text and tool-calling models run through the runtimes in [04](04-models-and-routing.md).
Image, video, and audio models mostly require Python, so they run in a supervised **media
sidecar** or through **ComfyUI**.

**Implemented (phase 10, `imperium-media`):** three agent tools, offered when configured.
`media_image` generates through an OpenAI-compatible images API (an `[endpoints]` entry and a
model; base64 or URL responses) or through ComfyUI (`comfyui_url` and an API-format workflow
file whose text contains `{{prompt}}`, and optionally `{{seed}}`, `{{width}}`, `{{height}}`;
queued with `/prompt`, polled through `/history`, downloaded from `/view`). Both implement the
`ImageGenerator` trait and are built from `backend` by `ImageGenerators`, so adding a backend is
an implementation and a `register` call; an unknown `backend` uses the images API.
`media_speak` uses an OpenAI-compatible speech API and `media_transcribe` an OpenAI-compatible
transcription API (LocalAI, whisper.cpp front-ends, or hosted services); transcription reads
only files inside the project. The same transcription service serves the app's push-to-talk
(`voice.transcribe`, or with `voice.transcription = "local"` a whisper.cpp server the daemon supervises, [07](07-desktop-ui.md#attachments-and-voice-input-implemented)). Generated files are written to the project's `media/` folder with a `.json`
provenance file beside each (prompt or text, model, size, time), and the session reports a
`media_created` event. Every media call asks first unless allowed for the session, since it can
cost money or send data to a service. Not yet: the managed Python sidecar, video, editing,
the gallery pane, and scheduling media jobs with the memory planner.

```toml
[media.image]
backend = "comfyui"
comfyui_url = "http://127.0.0.1:8188"
workflow = "D:/ComfyUI/workflows/sdxl_api.json"

[media.speech]
endpoint = "localai"      # an [endpoints] entry
model = "kokoro"
voice = "af_heart"

[media.transcription]
endpoint = "localai"
model = "whisper-large-v3"
```

## Backends

| Modality              | Default backend                         | Alternatives                              |
| --------------------- | --------------------------------------- | ----------------------------------------- |
| Image generation/edit | ComfyUI (managed or user-provided)      | Hosted APIs; no image model in sidecar    |
| Video generation      | ComfyUI workflows (e.g. Wan, LTX-Video) | Hosted APIs                               |
| Speech-to-text        | whisper.cpp (native, no Python)         | faster-whisper in the sidecar; hosted     |
| Text-to-speech        | Sidecar (e.g. Kokoro, Orpheus GGUF via llama.cpp) | Hosted                          |
| Music / audio         | Sidecar                                 | Hosted                                    |
| Vision input          | llama.cpp with `mmproj`, vLLM multimodal | Hosted                                   |

## Media sidecar

- A `uv` project in `sidecars/media/` (the folder exists with the `fake` pipelines only; real pipelines arrive with the models), installed into a managed environment on first use with
  the right PyTorch build for the detected hardware (CUDA, ROCm, MPS, CPU).
- Speaks line-delimited JSON-RPC 2.0 over stdio to the daemon; long jobs report progress events and can be cancelled. The protocol, its errors and the rule that a job writes only inside the output folder the daemon names are in `sidecars/media/PROTOCOL.md`. The default install has no PyTorch; the `torch-cpu`, `torch-cuda` and `torch-rocm` extras are declared and unused until the real pipelines land.
- Each pipeline declares its memory footprint so the [memory planner](04-models-and-routing.md#hardware-awareness)
  can schedule it alongside text models (for example, unloading an idle LLM before a video job
  when the user allows it).

## ComfyUI integration

- Imperium can install and supervise a ComfyUI instance or connect to an existing one.
- Workflows (ComfyUI JSON) are registered as **media tools** with typed inputs, so agents call
  `media.generate` with parameters rather than editing graphs.
- Users can import any ComfyUI workflow and expose selected inputs.

## Outputs

Generated files are session artefacts with provenance (model, seed, parameters, prompt), shown
in a gallery pane and addressable by agents for follow-up edits.

## Voice and speech model licences

`crates/imperium-media/voices.toml` lists every bundled or downloadable voice and speech model with its
source URL at a pinned revision, SPDX licence, attribution, SHA-256 and whether it may be
redistributed and used commercially. `imperium_media::licenses::check` refuses an entry that fails the
rules and returns the attribution; downloads and pickers call it first. An ordinary `cargo test` fails
when a catalogue id has no entry, a licence outside the allow list or no checksum. Allowed:
`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `CC0-1.0`, `CC-BY-4.0`.

Checked on 2026-12-27 from public file metadata, without downloading weights:

- whisper.cpp ggml `tiny`, `base`, `small`, `large-v3-turbo-q5_0`: MIT
  (<https://huggingface.co/ggerganov/whisper.cpp>, revision `5359861c739e955e79d9a303bcbc70fb988958b1`).
- Kokoro-82M and its voices: Apache-2.0 (<https://huggingface.co/hexgrad/Kokoro-82M>, revision
  `f3ff3571791e39611d31c381e3a41a3af07b4987`). Its `config.json` is not listed: the publisher's file
  metadata gives no SHA-256 for it, so whatever needs it must add a verified entry first.

Piper, reviewed and not in the catalogue until the open decision on copyleft engines is made:

- Engine: `rhasspy/piper` is MIT and archived; its successor `OHF-Voice/piper1-gpl` is GPL-3.0
  (<https://github.com/OHF-Voice/piper1-gpl>, checked 2026-12-27).
- Voices: the `rhasspy/piper-voices` repository card says MIT, but each voice has its own training
  data terms (<https://huggingface.co/rhasspy/piper-voices>, checked 2026-12-27). For example
  `en_US-lessac` was trained on Blizzard 2013 data with its own licence, so each voice needs its own
  review before it could be listed.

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
cost money or send data to a service. Not yet: editing,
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

## Video

`media_video` is offered when `[media.video]` names a ComfyUI server and at least one
workflow, and asks first; the request names the host, frames, rate, size, length and image.

```toml
[media.video]
comfyui_url = "http://127.0.0.1:8188"
workflow = "D:/ComfyUI/workflows/video_api.json"        # text to video
image_workflow = "D:/ComfyUI/workflows/i2v_api.json"    # image to video
timeout_minutes = 30
```

These keys are the user's alone. A workflow is API-format JSON containing `{{prompt}}`, and
optionally `{{image}}`, `{{seed}}`, `{{width}}`, `{{height}}`, `{{frames}}` and `{{fps}}`;
one without `{{prompt}}` leaves the tool out with a warning in the daemon's log. The image is
a PNG, JPEG or WebP of at most 20 MiB inside the project. The first `.mp4`, `.webm`, `.webp`
or `.gif` output (at most 512 MiB) is saved in `media/` with its provenance. A timeout or a
stopped session removes the job from ComfyUI's queue or interrupts it, best effort.

## Backends

| Modality              | Default backend                         | Alternatives                              |
| --------------------- | --------------------------------------- | ----------------------------------------- |
| Image generation/edit | ComfyUI (managed or user-provided)      | Hosted APIs; no image model in sidecar    |
| Video generation      | ComfyUI workflows (e.g. Wan, LTX-Video) | Hosted APIs                               |
| Speech-to-text        | whisper.cpp (native, no Python)         | faster-whisper in the sidecar; hosted     |
| Text-to-speech        | Sidecar (e.g. Kokoro, Orpheus GGUF via llama.cpp) | Hosted                          |
| Music / audio         | Sidecar                                 | Hosted                                    |
| Vision input          | llama.cpp with `mmproj`, vLLM multimodal | Hosted                                   |

## Sharing the machine with the language models

With local models on, speech from the sidecar and video on a loopback ComfyUI (`127.0.0.0/8`,
`::1`, `localhost`) claim memory before they run, one job at a time. When there is not enough, the
daemon asks before it unloads an idle model; a refusal fails the call. A model in use, queued or
held by an agent is never unloaded: the job waits up to 10 minutes and the session says so.
A ComfyUI on another machine is not scheduled. The memory a job needs is a fixed estimate
(speech 1 GiB VRAM and 2 GiB RAM, video 12 GiB VRAM), and the wait and the ask are fixed until the
settings `media.make_room`, `media.wait_minutes` and `media.video.vram_gb` exist.

## Media sidecar

- A `uv` project in `sidecars/media/` (`fake-speech` for tests and `kokoro-speech`), installed into a managed environment on first use with
  the right PyTorch build for the detected hardware (CUDA, ROCm, MPS, CPU).
- Speaks line-delimited JSON-RPC 2.0 over stdio to the daemon; long jobs report progress events and can be cancelled. The protocol, its errors and the rule that a job writes only inside the output folder the daemon names are in `sidecars/media/PROTOCOL.md`. The default install has no PyTorch; the `torch-cpu`, `torch-cuda` and `torch-rocm` extras carry Kokoro.
- Each pipeline declares its memory footprint so the [memory planner](04-models-and-routing.md#hardware-awareness)
  can schedule it alongside text models (for example, unloading an idle LLM before a video job
  when the user allows it).

### Speech through the sidecar

Off by default. Turn it on with both settings (all `[media.sidecar]` keys can only be set by you):

```toml
[media.sidecar]
enabled = true

[media.speech]
backend = "sidecar"       # default "openai", which needs `endpoint`
model = "kokoro-speech"   # the sidecar's speech pipeline
# voice = "af_heart"      # the default; any English voice (see below)
```

- **Setup.** `uv` must be on `PATH`. `imperium media setup` names the download size, asks, and sets
  up into `<data>/runtimes/media/<hash>` from files built into the daemon, so no source checkout is
  needed. `imperium media status` only reports. An agent's first speech call in a session asks you
  with an approval of its own, which no permission rule or session mode answers. Nothing is
  downloaded otherwise, and agent commands cannot run the setup.
- **What setup downloads.** The PyTorch build for `media.sidecar.device` (`auto` asks the
  hardware), Kokoro, its English G2P with the spaCy model (locked in `uv.lock`), and Kokoro-82M at a
  pinned revision with all English voices: about 600-700 MB on CPU, 3-4 GB with CUDA, 5 GB with
  ROCm. A later change of `device` needs the runtime folder removed and set up again.
- **Voices.** English only: the American `a*` and British `b*` voices
  (`sidecars/media/PROTOCOL.md`). The model chooses the voice in `media_speak`, so anything not on
  that list, paths included, is refused.
- **Running.** The process starts on the first call, offline (`HF_HUB_OFFLINE=1`) with a scrubbed
  environment, writes only to a staging folder, and the daemon saves the WAV in `media/` with its
  provenance. It stops after `idle_minutes` without a job, or earlier when a language model needs
  its memory and no job holds it. A crash is restarted by the next call, with a wait that grows to
  at most a minute.
- `media.image.backend = "sidecar"` is refused: use `openai` or `comfyui`.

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

## Voice effects

The daemon can put a short chain of built-in effects on read-aloud audio from Kokoro or a hosted
speech service (`crates/imperium-core/src/voice_fx.rs`). The operating system's voices get a voice,
rate and pitch only. The chain is data: at most four stages from a closed set, each with a `wet`
share (0 to 1). Nothing is loaded by name and no user code runs.

| `stage` | Parameters |
| --- | --- |
| `lowpass` | `cutoff_hz` 200 to 12000 |
| `highpass` | `cutoff_hz` 20 to 4000 |
| `ring_mod` | `freq_hz` 10 to 2000 |
| `chorus` | `delay_ms` 5 to 40, `depth_ms` 0 to 4, `rate_hz` 0.1 to 5 |
| `bitcrush` | `bits` 4 to 16, `downsample` 1 to 8 |
| `vocoder_light` | `carrier_hz` 50 to 400 |
| `reverb_small` | `decay` 0.1 to 0.8 |

Effects apply to each sentence's clip (mono 16-bit WAV; a hosted service is asked for WAV when a
chain applies). The output is clamped to 16 bits, tails have a fixed length, and the same input
gives the same bytes on Windows, Linux and macOS (golden-sample test).

## Personality voices

A personality can have a voice profile, `<id>.voice.toml`, found in the personality lookup order
(the config folder's `personalities/`, then workflow packs, confined to the pack), then among the
profiles compiled into the app (`crates/imperium-core/voices/`).

```toml
archetype = "synthetic-ai"  # narrator, mentor, stoic, sage, synthetic-ai, trickster, warrior,
                            # cheerful, cool, noble, energetic, gentle
rate = 1.05                 # 0.5 to 2, times voice.speak.rate
pitch = 1.0                 # 0.5 to 1.5, operating-system voices only
timbre = "bright"           # neutral, warm, bright, dark (a description only)

[base.kokoro]               # also [base.piper], [base.os]
voice = "am_michael"        # kokoro and piper ids must be in the licence manifest

[[fx]]
stage = "highpass"
cutoff_hz = 180.0
```

Unknown keys are refused, and there is no field for a recording or a person's name. A file over
16 KiB or one that cannot be used is ignored with a warning. `voice.speak.personality_voice` is
`auto` (the active personality's profile, read for every utterance), `off`, or a voice id that
replaces the profile's voice. A profile with no voice for the engine keeps the user's own, with its
rate and effects. `voice.speak` takes an optional `personality` for a preview, and `voice.audio`
text chunks carry the profile's voice, rate and pitch for the operating system's voices.
`personalities.list` reports `has_voice`.

## Voice smoke test (by hand)

`node scripts/voice-smoke.mjs <path-to-daemon.json>` speaks a sentence with real Kokoro through a running daemon,
transcribes the result with the real local whisper base model and fails unless at least 80% of the words come back.
It needs both installed and `voice.speak.engine` set to `kokoro` (or `auto` with the media sidecar set up). It takes
the GPU or many cores, so run it under the hardware lock. It changes no setting, downloads nothing and is not a CI job.
The browser journeys (J8, J22 to J24) cover the app against a fake daemon on Chromium and WebKit; nothing runs the
desktop app end to end on Windows or macOS.

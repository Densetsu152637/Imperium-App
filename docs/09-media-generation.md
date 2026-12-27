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

## Media sidecar

- A `uv` project in `sidecars/media/` (the folder exists with the `fake` pipelines only; real pipelines arrive with the models), installed into a managed environment on first use with
  the right PyTorch build for the detected hardware (CUDA, ROCm, MPS, CPU).
- Speaks line-delimited JSON-RPC 2.0 over stdio to the daemon; long jobs report progress events and can be cancelled. The protocol, its errors and the rule that a job writes only inside the output folder the daemon names are in `sidecars/media/PROTOCOL.md`. The default install has no PyTorch; the `torch-cpu`, `torch-cuda` and `torch-rocm` extras are declared and unused until the real pipelines land.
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
model = "fake-speech"     # a sidecar pipeline
```

- **Setup.** `uv` must be on `PATH`. `imperium media setup` names the download size, asks, and sets
  up into `<data>/runtimes/media/<hash>` from files built into the daemon, so no source checkout is
  needed. `imperium media status` only reports. An agent's first speech call in a session asks you
  with an approval of its own, which no permission rule or session mode answers. Nothing is
  downloaded otherwise, and agent commands cannot run the setup.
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

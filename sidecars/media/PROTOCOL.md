# Media sidecar protocol (version 1)

`python -m imperium_media --output-dir DIR` speaks line-delimited JSON-RPC 2.0 over stdio: one
JSON object per line, UTF-8, `\n` terminated, no batches. Stdout carries protocol lines only;
logs go to stderr or to `job.log`. A line over 1 MiB is discarded and answered with a parse error
(`id: null`); a malformed line gets an error and the sidecar keeps serving. End of stdin cancels
running jobs and exits 0.

`DIR` is the one folder jobs may write into; the daemon names it at launch.

## Methods

| Method | Params | Result |
| ------ | ------ | ------ |
| `system.hello` | none | `{protocol: 1, sidecar, device}`; `device` is `cuda`, `rocm`, `mps` or `cpu` |
| `pipelines.list` | none | `{pipelines: [{id, modality, model, vram_bytes, ram_bytes}]}`; `modality` is `speech` (image generation is out of scope for the sidecar: the owner decided P9 voice uses Kokoro-82M speech with no image model); the sizes are what loading the pipeline claims |
| `pipeline.load` | `{pipeline}` | `{loaded: true}` |
| `pipeline.unload` | `{pipeline}` | `{loaded: false}` |
| `job.run` | `{pipeline, job_id, output, params}` | `{output, mime, bytes, sha256}` when the job ends |
| `job.cancel` | `{job_id}` | `{cancelled: bool}`; false when no such job is running |

`job.run` needs the pipeline loaded. The response arrives when the job ends, and other requests are
served meanwhile (that is how `job.cancel` reaches a running job). `job_id` is chosen by the
caller and unique among running jobs.

### Pipelines

- `fake-speech`: `params` `text` (required, valid Unicode), `seconds` (0..30, default 0.5), `seed`,
  `steps` (1..1000, default 4), `step_delay_ms` (0..10000, default 0; makes a job slow enough to
  cancel). Output is a deterministic mono 16-bit 16 kHz WAV.

- `kokoro-speech` (Kokoro-82M, English only): `params` `text` (required, at most 10000
  characters), `voice` (default `af_heart`; one of the American `a*` or British `b*` voices that
  setup downloaded, anything else is `-32602`), `speed` (0.5..2, default 1). Output is a mono
  16-bit 24 kHz WAV. It loads only files under `$IMPERIUM_MEDIA_MODELS`, with `weights_only`, and
  never uses the network. It reports `vram_bytes` 0 on a CPU or MPS device.

There is no image pipeline.

## Notifications (sidecar to daemon, no `id`)

- `job.progress` `{job_id, fraction, stage}`: `fraction` in 0..1, rising, ending at 1.0 before the
  output is written.
- `job.log` `{job_id, level, message}`: sent by real pipelines; text is untrusted.

## Output-folder rule

`output` is a plain relative path inside `DIR`: `/`-separated, no empty, `.` or `..` parts, and no
absolute path, drive letter, NUL, `:` or `\` anywhere. A part that is a Windows reserved device
name (CON, PRN, AUX, NUL, COM1-9, LPT1-9, in any case, with or without an extension) is refused too.
Any of these is refused with `-32010` before the job runs, on every platform. The path is then
resolved with symlinks followed and must be a file strictly inside `DIR`, else `-32010`.

The file is written to a private temp file in the same folder (`.<job>.<random>.part`, created
exclusively and never through a symlink) and renamed, so a reader never sees a partial output, two
jobs on one output never share a temp file, and a cancelled or failed job leaves nothing behind.
The last rename wins; on Windows a rename that loses the race fails with `-32011`.

A `job_id` is free again before the job's response is sent, so it may be reused at once.

## Errors

| Code | Meaning |
| ---- | ------- |
| -32700 | line over the cap, not UTF-8 or not JSON (`id: null`) |
| -32600 | not a JSON-RPC 2.0 request object |
| -32601 | unknown method |
| -32602 | invalid params |
| -32603 | internal error (the sidecar keeps serving) |
| -32001 | unknown pipeline |
| -32002 | pipeline not loaded |
| -32003 | job cancelled (the `job.run` response) |
| -32004 | a job with that `job_id` is already running |
| -32010 | output outside the output folder |
| -32011 | the output could not be written |

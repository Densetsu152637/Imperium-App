# 04 — Models and routing

## Model sources

| Source               | Transport                                  | Notes                                       |
| -------------------- | ------------------------------------------ | ------------------------------------------- |
| Hosted endpoint      | OpenAI-compatible Chat Completions / Responses | OpenRouter, Together, Groq, DeepInfra, self-hosted, vendor APIs |
| Anthropic-compatible | Messages API                               | Optional adapter                            |
| llama.cpp            | Supervised `llama-server` (OpenAI-compatible) | Native on all platforms                  |
| vLLM                 | Supervised `vllm serve` (OpenAI-compatible) | Linux, Windows through WSL2, Docker, or remote host |
| External local       | Ollama, LM Studio, TabbyAPI, etc.          | Registered as endpoints; not supervised     |

Everything speaks OpenAI-compatible HTTP internally, so routing and telemetry are uniform.

## Model registry

Each entry records:

- **Identity:** id, display name, source, family, quantisation, file path or endpoint.
- **Capabilities:** tool calling (native / grammar), vision, audio, context length,
  structured output, reasoning mode.
- **Quality tier:** `basic`, `standard`, `strong`, `frontier` — user-editable, seeded from
  bundled defaults for well-known families.
- **Price:** USD per million input/output/cached tokens for hosted; for local, an optional
  energy cost per hour (default 0) plus an occupancy cost (memory held).
- **Footprint (local):** weights size, KV-cache bytes per token, runtime overhead.

Hosted catalogues are refreshed from endpoints that list models (`/v1/models`, OpenRouter's
pricing API); users can pin or hide entries.

## Local model discovery

**Implemented (phase 4):** `models.folders` are scanned recursively when the daemon starts
(symbolic links to folders are not followed). GGUF files, split sets (`name-00001-of-0000N`,
counted once with the parts' total size, skipped if a part is missing), and `mmproj`
projectors (attached to the other models in their folder) are recognised. Each model's id is
its file name without `.gguf` or the split suffix; use it as `llamacpp:<id>`. GGUF headers are
read for architecture, layers, head counts, embedding and head sizes, context length, and
quantisation, skipping the tokenizer arrays. `imperium models local` and the desktop's Local
models panel list what was found and whether each fits. Hugging Face folders (`config.json`
and safetensors) are found too, for vLLM. Watching folders for changes and network and SSH
paths are later work.

**Implemented (layouts):** the scanner also understands the layouts models are usually left in.

- **LM Studio and the download folder:** `<publisher>/<repo>/<file>.gguf`. The two folders above
  a file name its repository (`lmstudio-community/Qwen3.5-9B-GGUF`), shown beside the id.
- **The Hugging Face cache:** a `models--<org>--<name>` folder (such as
  `hub/models--unsloth--Qwen3-4B-Instruct-2507-GGUF`) is the repository `<org>/<name>`; only the
  snapshot `refs/main` names is scanned (every snapshot when there is no `refs/main`), and the
  cache's `blobs` and `.no_exist` placeholders are skipped. A safetensors model in a snapshot is
  named after its repository (`Qwen3-0.6B`), not its revision hash.
- **Projectors:** with one `mmproj` file in a folder it goes with every model there; with
  several, each model gets the one whose name matches its own best.
- **Left out, with the reason:** hidden folders (`.locks`, `.cache`), diffusers pipelines (a
  folder with `model_index.json`, whose `text_encoder` and `vae` folders are not chat models),
  and GGUF files that are not language models (architectures such as `flux` or `qwen_image`,
  or a header with neither layers nor context length). These are listed as skipped, not as
  models that do not fit.
- A vLLM model on a machine that cannot run vLLM (anything but Linux, WSL2, or Windows with vLLM
  set up in WSL2) says so (`problem` in `models.local`) instead of reading *does not fit*.
- **Cursus weight files** (Princeps): a lone `.safetensors` file whose header marks it as one is a
  `cursus:<stem>` model, served by
  [`cursus-server`](#cursus-models-cursus-server-implemented-stage-1); any other lone safetensors
  file stays unlisted.

## Setting up models from the app

**Implemented:** everything needed to use models already on disk is available over the protocol,
the desktop's Local models page (the model dialog, from the title bar's *Local models* button)
and Settings → Models, where model folders are added
([07](07-desktop-ui.md#setting-up-models-implemented)), and the CLI. Each change is written to the user's `config.toml` through the settings table and applied to
the running daemon at once; the configuration layers kept for later model-settings saves are
read again, so such a save never brings an old value back.

| Method | CLI | Does |
| --- | --- | --- |
| `models.add_folder` `{path}` | `imperium models folders add <path>` | Adds an absolute folder to `models.folders` (once), scans at once (starting the local runtime if it was not running), returns `models.local` |
| `models.remove_folder` `{path}` | `imperium models folders remove <path>` | Removes it and scans again; nothing in the folder is touched |
| `models.rescan` | `imperium models folders rescan` | Scans the model folders and the download folder again and returns the listing with `found`, `added` and `removed` ([local models off by default](#local-models-are-off-by-default-implemented): it lists models as off and starts nothing) |
| `models.local` | `imperium models folders`, `imperium models local` | Also reports `configured_folders` (removable), `default_model`, and per model `repo`, `mmproj`, and `problem` |
| `models.use` `{model}` | `imperium models use <id>` | Sets `models.default` from a local model id (`llamacpp:<id>`), a model-table id (its spec), or a spec |
| `models.test` `{model, prompt?}` | `imperium models test <id>` | Loads the model if needed (as any session would, through the supervisor) and sends one short prompt; returns the reply, completion tokens, seconds, tokens per second (llama.cpp's own measurement when it reports one), and the load wait, or why it failed. Works for hosted models too |
| `models.bench` `{model?, cold?}`, `models.bench_results` `{model?}`, `models.bench_cancel` `{run_id}` | `imperium models bench [<id>] [--results] [--warm]` | The [local model benchmark](#local-model-benchmark-implemented): starts a run (one run at a time), lists saved results and this session's runs, stops a run |
| `models.tune`, `models.tune_status`, `models.tune_cancel` | `imperium models tune <model> [--minutes N]` | [Tunes a local model](#tuning-a-local-model-implemented) on this computer: starts the search, reports it and the kept profiles, stops it. Starting and stopping are the user's own calls |
| `models.add_endpoint` `{id, base_url, api_key?, model?, make_default}` | — | Writes `[endpoints.<id>]` with the key as a keychain reference (`<id>-api-key`), optionally making `<id>:<model>` the default |
| `runtime.status` | `imperium runtime status` | See [runtime readiness](#runtime-readiness); also `update_check` (the last daily check, [updates](#llamacpp-updates)) and `offers` (the downloads on offer, none started) |
| `runtime.set_server` `{path}` | `imperium runtime use [<path>]` | Sets (or with null clears) `runtime.llamacpp.custom_path`; models loaded from then on use it. Answered only to a process of the user's own on the local socket ([who may call it](#llamacpp-updates)) |
| (CLI only) | `imperium runtime use --build <bNNNNN>` | Rolls back (or forward) to an installed llama.cpp build, such as the one kept before an update; nothing is downloaded |
| (CLI only) | `imperium runtime vllm setup\|status\|remove` | The managed vLLM environment ([backends](#runtimes)); runs on this machine, not through the daemon |
| `runtime.install` `{release, exact?}` | `imperium runtime install [--yes] [--tag <release>]` | Installs the llama.cpp release the user approved (`release`, such as `b12900`: the latest as `runtime.check_update` showed it, or the pinned one) for this machine in the background with `runtime.install_progress` notifications, falling back to the next build when one does not run ([runtimes](#runtimes)). It is refused when the latest has changed since the approval, unless `exact` (`--tag`) says the user chose that build. The CLI shows the source, size and SHA-256 digests and asks first, installs exactly the release it showed, and when that has no build that runs here shows the pinned release and asks again. Answered only to a process of the user's own on the local socket; new loads use it unless a custom server is set |
| `runtime.check_update` `{force?}` | (`imperium runtime status` and `update`) | Looks for a newer llama.cpp release (`ggml-org/llama.cpp`'s latest, not the pinned one), at most once a day unless `force`, and says what updating would download, how much, and where it would go ([updates](#llamacpp-updates)); downloads nothing |
| `runtime.update` `{release, exact?}` | `imperium runtime update [--yes] [--tag <release>]` | Installs the release the user approved (`release`: the latest as `runtime.check_update` showed it) beside the build in use, smoke-tests it, and switches to it with `runtime.install_progress` notifications; for a `custom_path` outside Imperium's folders it goes in a sibling folder instead ([updates](#llamacpp-updates)). Refused when the latest has changed since the approval, unless `exact` (`--tag`) says the user chose that build, which may be older than the one in use. The call is the user's yes, and is answered only to a process of the user's own on the local socket |
| `runtime.update_external` | — | Runs the package manager's upgrade of the `llama-server` in use (winget, scoop, Chocolatey, Homebrew; the llama.cpp package only) in the background with `runtime.update_progress` notifications; refused while a model is loaded from it ([updates](#llamacpp-updates)) |

`models.default`, `models.folders`, and `runtime.llamacpp.custom_path` set with `config.set`
(Settings) apply at once in the same way.

- Users configure any number of **model folders** (local paths, network shares, or paths on an
  SSH host). The daemon scans them recursively and watches for changes.
- Recognised: GGUF files (including split `-00001-of-0000N` sets and `mmproj` projectors) for
  llama.cpp; Hugging Face directories (`config.json` + safetensors) for vLLM; diffusion model
  folders for the media sidecar.
- GGUF headers are parsed for architecture, layer count, head counts, embedding size, context
  length, and quant type — enough to compute the memory footprint without loading the model.
- Optional Hugging Face Hub search and download into a chosen folder.

## Downloading from Hugging Face

**Implemented:** the daemon downloads models from the Hugging Face Hub into
`models.download_dir` ([configuration](10-configuration.md#implemented-settings)), under
`<owner>/<repo>/`, where the scanner finds them. The folder is scanned with `models.folders`
(when it is not already inside one), and again when a download finishes, so the model is in
`models.local` at once without a restart.

```bash
imperium models files Qwen/Qwen3-8B-GGUF          # quantisations, sizes, and whether each fits
imperium models pull Qwen/Qwen3-8B-GGUF            # Q4_K_M by default
imperium models pull Qwen/Qwen3-8B-GGUF --quant q8_0
imperium models pull unsloth/gemma-3-4b-it-GGUF --mmproj
imperium models pull owner/repo --file model-Q5_K_M-00001-of-00002.gguf --revision main
imperium models pull Qwen/Qwen3-8B                 # a safetensors folder, for vLLM
imperium models cancel dl-1
```

- **What is chosen.** The Hub's file listing (`/api/models/<repo>/tree/<revision>`) gives each
  file's size and, for large files, its SHA256. In a GGUF repository each quantisation is one
  choice; it is read from the file name (`Q4_K_M`, `IQ4_XS`, `BF16`, `MXFP4`, ...) or, failing
  that, the folder, and matched without regard to case. Split sets (`-00001-of-0000N`) are
  downloaded whole, even when `--file` names one part. With neither `--quant` nor `--file`, the
  only quantisation is taken, else `Q4_K_M`, else the safetensors folder. `mmproj` projectors
  are left out unless asked for (`--mmproj` takes the F16 one when there are several). In a
  safetensors repository the top-level weights, `*.json` (config, generation config,
  tokenizer, index), and tokenizer files (`tokenizer.model`, `*.tiktoken`, `merges.txt`,
  `vocab.txt`, `*.jinja`) are downloaded; `.bin` and `.pth` checkpoints and subfolders such as
  `original/` are not.
- **Fit.** `models.hf_files` estimates whether each choice fits this machine: weights, the KV
  cache (see [KV-cache estimates](#kv-cache-estimates-implemented)) and the runtime's overhead,
  or, when the KV cache could not be worked out, a fifth of the weights in its place. It is
  judged against the machine's total VRAM and RAM less the RAM headroom, the budget
  `models.recommend` uses, so the answer does not change with what is loaded at the moment. The
  answer is `gpu`, `partial`, `cpu`, or `none`, as in `models.local`. Each variant also has
  `context_trained`, the context the model was trained for when its header or `config.json`
  says, the most a context-length choice should offer. `models.local`'s `HardwareInfo` reports
  that budget as `budget_total_vram_bytes` (the GPUs models are planned on) and
  `budget_total_ram_bytes` (RAM less the headroom), so a client judges fit at other contexts
  against exactly what the daemon uses. vLLM folders need Linux
  (or WSL2 on Windows) and the GPU.
- **Downloading.** Each file streams to `<file>.part`; an interrupted download resumes from it
  with a `Range` request (from scratch if the server ignores the range). The SHA256 is checked
  when the listing gave one, and a mismatching file is deleted. Only then is the file renamed
  into place. A file already present with the listed size is kept. Downloads run in the
  daemon, so closing the terminal does not stop them; `imperium models cancel` does, leaving
  the `.part` files to resume from. One download per repository runs at a time.
- **Disk space.** Before a download starts, the daemon reads the free space of the drive that
  holds `models.download_dir` (its nearest folder that exists) and counts what is still to come:
  the files not yet present, less what their `.part` files hold, plus what the downloads still
  running have left. When that would leave less than 2 GiB free, `models.download` refuses and
  says how much is needed and free. `models.local` reports the same free space as
  `hardware.download_dir_free_bytes`.
- **Card tags.** Before a download's first byte, the daemon reads the repository's card tags from
  the Hub and records what they say in `hub-card-tags.json` in the data folder; every scan puts it
  back on the repository's models. A model only its tags mark as one whose refusals were removed so
  keeps the mark in `models.local` and does not decide auto-mode permissions unless you allow it
  ([auto mode](05-tools-and-isolation.md)). Tags that cannot be read count as a mark until another
  download from the repository reads them; a mark, once read, stays. A reading that cannot be
  recorded fails the download. Models downloaded before this record existed have no reading:
  downloading one again reads the tags without fetching the files again.
- **Removing.** `models.remove` (`model`, `repo?`) deletes a model the daemon downloaded: each
  finished download is recorded in `model-downloads.json` in the data folder, and only those
  records are removed, from `models.download_dir` only. The record's folder must be where the
  download folder puts its repository; every file is checked from the download folder down
  (no symbolic link or junction on the way, its canonical path inside the folder). A file
  another recorded download in the same folder lists, such as a vision projector two
  quantisations share, stays until the last of them goes. It refuses a model that is loaded or
  in use, the default (`models.default`), one still downloading, and one it did not download;
  model ids are file names, so when the id names downloads from two repositories, `repo` must
  say which. Empty folders left behind are removed and the folders are scanned again. Only the
  user's own process may call it (`-32005` to a paired phone, a command an agent ran, or a plain
  token holder over TCP).
- **Tokens.** Gated and private repositories need a token, sent as `Authorization: Bearer`:
  `HF_TOKEN` in the daemon's environment, or a keychain secret named `huggingface`
  (`imperium secret set huggingface`). A request without one that the Hub refuses says so; the
  token is never logged. Accept a gated model's terms on its Hub page first. `HF_ENDPOINT`
  points the daemon at a mirror, as it does for `huggingface_hub`.
- **Protocol.** `models.hf_files` (`repo`, `revision?`) returns the variants, the default, the
  projectors, every file, and the destination. `models.download` (`repo`, `quant?`, `file?`,
  `revision?`, `mmproj?`) checks the request against the listing, then returns a
  `DownloadJob` whose `job_id` the `models.download_progress` notifications carry (file,
  bytes done and total, `state` of `running`, `done`, `failed` with a `message`, or
  `cancelled`). `models.downloads` lists jobs since the daemon started;
  `models.download_cancel` (`job_id`) stops one. The desktop's
  [model browser](07-desktop-ui.md#model-browser-implemented) and Local models page start
  downloads and show their progress.

### Searching, recommending and model cards (implemented)

- **Search.** `models.hf_search` (`query?`, `task?`, `library?`, `sort?`, `limit?`) asks the
  Hub's `/api/models` for repositories with the `gguf` (default) or `safetensors` library tag;
  `task` is the Hub's `pipeline_tag` (`text-generation`, `image-text-to-text`, ...), and `sort`
  is `downloads` (default), `likes`, `trending` (the Hub's `trendingScore`) or `updated`; at
  most 100 results (20 by default). Each result has the repository, uploader, downloads, likes,
  whether it is gated, when it last changed, its task and tags, its parameter count when the Hub
  read one from a header, and `chat` (a chat template ships with it, or it is tagged
  conversational). The token and `HF_ENDPOINT` apply as for downloads. Everything a search
  returns is the uploaders' text: clients show it as untrusted data.
- **Recommend.** `models.recommend` (`need?` of `chat`, `code`, `vision` or `tools`; `limit?`,
  5 by default and at most 20; `context?`, 8192 by default) ranks models to download for this
  machine. The candidates are the curated `[[models.suggestions]]` that meet the need (at most
  4), then Hub search results (GGUF repositories of the need's task, `coder` in the name for
  `code`) that are chat models, to 10 in all. A gated result is left out without a token. Each
  candidate's file listing is read (3 at a time), and the header of its smallest GGUF with
  `Range` requests: a repository whose header the token may not read (a gated one whose terms
  were not accepted) is left out, and the header's attention layout gives the KV cache for
  `context` tokens. Without a readable header the KV cache is an allowance of 16 KiB a token
  per billion parameters (32 to 512 KiB), which overstates mixture-of-experts and
  grouped-query models. The budget is the machine's total VRAM and RAM less the RAM headroom
  (nothing else loaded). Ranking: fit (`gpu`, then `partial`, then `cpu`; nothing that does not
  fit), then more parameters (the capability proxy; from the Hub or guessed from the size and
  quantisation), then more recently updated, then more downloads. One variant per repository:
  its best fit, then the [quantisation preference](#model-download-suggestions), then the
  smaller; a 1- or 2-bit build (`IQ1`, `IQ2`, `Q2`, `TQ`) is taken only when no 3-bit or larger
  one fits. Safetensors folders are considered on Linux only. Each recommendation gives the
  repository, variant (pass it as `quant` to `models.download`), runtime, model id, size, fit,
  context, parameters, `source` (`curated` or `search`), `known_publisher` (the uploader is a
  model maker or one of the main quantisers Imperium lists; false means check the repository)
  and a `reason` in words. `skipped` says which repositories were left out and why.
- **Model card.** `models.hf_card` (`repo`, `revision?`) returns the repository's `README.md`,
  at most 64 KiB (`truncated` says when it was cut), and an empty text when there is none. It is
  the uploader's text: clients show it as untrusted plain text, never as HTML or instructions.

### KV-cache estimates (implemented)

`models.hf_files` variants and `models.local` rows carry an estimate of the KV cache beside the
weights, so a client can show what a model needs at a chosen context length and cache type.

- **Where it comes from.** For a Hub GGUF repository the daemon reads the header of the
  smallest variant's first file with HTTP `Range` requests from where the reader stopped: the
  first asks for 2 MiB and each later one for twice the last, so most headers cost one request.
  Arrays of fixed-size values (token types, scores) are skipped without being fetched, and
  nothing past 64 MiB is read. A server that ignores `Range` has its answer cut at 64 MiB. The
  attention layout is the model's, not the quantisation's, so that one header serves every
  GGUF variant. What a header gave is kept in `hub-kv-layouts.json` in the data folder, by
  repository and the file's SHA-256 from the listing (which changes with its content), so
  `models.hf_files` and `models.recommend` read an unchanged file's header only once; a refusal
  or a failed request is not kept. A safetensors folder's `config.json` (its `text_config` for a multimodal
  model) is read instead. A local model's own header is used for its row.
- **What is computed.** Per layer, the KV heads times the key and value head sizes
  (`attention.key_length` and `value_length`, else the embedding width over the heads; in
  `config.json`, `head_dim` else `hidden_size / num_attention_heads`). Sliding-window layers
  keep at most the window: they are counted from a per-layer pattern in the header, a period
  (`attention.sliding_window_pattern`), or the period llama.cpp sets for the architecture
  (`gemma2` and `gpt-oss` 2, `cohere2` 4, `gemma3` 6); in `config.json` from `layer_types`.
  Multi-head latent attention (`attention.kv_lora_rank`, DeepSeek) caches the latent and the
  rotary part once per layer. A hybrid model that says which layers hold attention
  (`full_attention_interval`, as Qwen3-Next and Qwen3.5 give it: every n-th layer is full
  attention, the rest keep a small fixed state) counts only those layers, exactly. A window with
  no known pattern and hybrid models with state-space layers that do not say which layers hold
  attention are counted as full attention and marked `estimate`.
- **Fields.** `kv_bytes` is the cache at `kv_context` tokens with an f16 cache (a Hub variant
  at its trained context, at most 8192; a local row at the context its agents get).
  `kv_bytes_per_token` gives the bytes per token of the full-attention layers for `f16`, `q8_0`
  and `q4_0` caches (blocks of 32 with a 2-byte scale), and `kv_window` with
  `kv_window_bytes_per_token` the windowed layers, so a client works out any context as
  `full × context + window × min(context, kv_window)`. `overhead_base_bytes` and
  `overhead_bytes_per_token` give the runtime overhead at any context as
  `max(512 MiB, overhead_base_bytes + overhead_bytes_per_token × context)` (absent when the
  header gives no embedding width or vocabulary: 512 MiB flat), the same figure the planner uses. `kv_estimate` is `exact` or `estimate`;
  `kv_reason` says why there is no estimate (no header could be read, no layer count) or what it
  leaves out.

## Model download suggestions

**Implemented:** when a session needs a model and the best one available is poor for the task,
the daemon offers to download a suitable local model from Hugging Face. Nothing is downloaded
without the user's consent, and `models.suggest_downloads = false`
([configuration](10-configuration.md#implemented-settings)) turns it off.

**When.** The daemon watches each session's root agent when a turn starts (with the user's
message) and after each model call (with its prompt size), and checks, in order
(`imperium_local::suggest::detect`):

1. Nothing is suggested unless local models are wanted: `routing.prefer = "local"`, or the
   session's own model is local (`llamacpp:` or `vllm:`).
2. No local model is installed: a general model (`need = "local"`).
3. The message names an image file (a word ending in `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`,
   or `.bmp`) and no local model has a vision projector: a vision model (`vision`).
4. The prompt is longer than every local model's context length (from its GGUF header): a
   model that reads that much (`context`).
5. `routing.prefer = "local"` but routing an ordinary task (default tier, no tags) picks a cloud
   model, because no local row in the model table can run: a general model (`local`).

Agents can also ask with the `suggest_local_model` tool (`task`, `needs` from `chat`, `code`,
`vision`, `tools`, `context`, and `context_tokens` for `context`); the most specific need named
is used (vision, code, tools, context, then chat). The tool only proposes: it never asks for
permission, and the user still decides. Tool-calling and code needs come only from the tool,
since the model table records no capabilities yet.

At most one suggestion is made per need per session, whether it was accepted, dismissed, or
nothing fitted (a failed Hub listing also counts, so the Hub is not asked on every turn).

**What.** Candidates are the `[[models.suggestions]]` rows whose `capabilities` cover the need
(`chat` for `local` and `context`, which also needs `context` at least the prompt size). Each
candidate's file listing is read from the Hub (the same `/api/models/<repo>/tree/main` listing
as `models.hf_files`; no other network use), and every GGUF quantisation is sized against this
machine as `models.hf_files` does (`gpu`, `partial`, `cpu`, `none`), counting a vision
candidate's projector (the F16 one when there are several). The best is chosen by fit (GPU,
then partial offload, then CPU; never one that does not fit), then size class (larger first),
then the candidate's place in the list, then quantisation preference (`Q4_K_M`, `Q5_K_M`,
`Q6_K`, `Q8_0`, `Q4_K_S`, `IQ4_XS`, ... then others), then smaller size.

**Asking.** The session gets a `model_suggestion` event (`id`, `need`, `repo`, `quant`,
`model` it will be as `llamacpp:<id>`, `size_bytes`, `fit`, `reason`, `mmproj`). Clients answer
with `session.suggestion_respond` (`session_id`, `suggestion_id`, `action`):

- `download` starts the download as `models.download` would (same job, progress
  notifications, and rescan when done) and returns the job. A `model_suggestion_update` follows
  with `state = "downloading"` and the `job_id`, then `ready` with the `model` once the folders
  were rescanned (switch with `session.control` `set_model`), or `failed` / `cancelled` with a
  `message`.
- `dismiss` (not now): `dismissed`; that need is not suggested again in the session.
- `never` (don't ask again): turns `models.suggest_downloads` off at once and writes `false` to
  the user config file, so it stays off after restarts; `disabled`. This is a global switch,
  not a per-need dismissal list; turn it on again in Settings.

The suggestion events are journalled with the session, but which suggestions wait for an answer
is kept in memory, so after a daemon restart an old suggestion can no longer be answered. The
desktop shows a card ([07](07-desktop-ui.md)); `imperium chat` prints the suggestion and reads
`/download`, `/dismiss`, or `/never`.

## Runtimes

Before a GGUF model loads, Imperium compares its pre-tokenizer (`tokenizer.ggml.pre`) and
architecture with the installed llama.cpp build. A model that needs a newer build is listed with
that build and `imperium runtime update`, is off, and cannot be made the default. If it already is,
`models.default` stays as you set it and is skipped as an unset default is: a session that names no
model waits for one (or is refused, if it cannot wait) with the reason, and no other model, local or
cloud, takes its place. The model list marks it as the default and says why; a session is told once
per daemon start and model. It is used again as soon as llama.cpp can run it. A model you name for a
session is not replaced. The tables are in
`crates/imperium-local/src/preflight.rs`: add a row when llama.cpp learns a type after the pinned
release. A type that is not listed is tried, and a refusal by the server gives the model the same
problem until the runtime changes. `imperium runtime status` lists the models the build is too old
for.

The command line and exit code of every model server are in the daemon log, without API keys or
tokens. A failed load returns the last lines the server printed. The placement
`gpu (experts in RAM)` means that a mixture-of-experts model runs on the GPU with the experts of its
first `cpu_moe_layers` layers in RAM.

**Agents cannot install, update or switch a runtime on their own.** Run by an agent, `imperium
runtime install|update|remove|use` (also `runtime vllm setup|remove`) and `imperium config
set|unset` of the `runtime.*` keys that name a binary, a path, extra arguments, a version, an
image or the update policy are on the [safety floor](05-tools-and-isolation.md): they ask the
user every time in every permission mode, and an allow rule does not lift it. File tools asking
to write under `<data>/runtimes` (the installed builds and the managed vLLM environment), or
under a build `runtime.update` installed beside a `llama-server` the user keeps outside
Imperium's folders, are refused outright, and a command that names either folder asks every
time (written as an absolute path: a relative path, `~`, `%APPDATA%` or a variable is not seen);
the OS and container tiers mount that build read-only. `imperium runtime install|update|use`
write nothing themselves: the daemon downloads, installs and switches (`--build` included), and
only for the user's own process, so a script, an alias or a copied `imperium` run by an agent
gets the same refusal. `imperium runtime vllm setup|remove` run in the command's own process and
refuse when it, or a process it descends from, carries the daemon's spawned mark. Under the `policy` tier the floor's reading of command text is a best-effort speed bump that a command obfuscated far enough can get past. The daemon's user-only checks above read no command text, so spelling tricks do not pass them, but they are guards that decide from process ancestry and the spawned mark, not boundaries: a process an agent detaches outside its own tree with the mark cleared is not caught. The only boundary is the OS or container isolation tier, which becomes the default (see [what holds](05-tools-and-isolation.md#what-holds-and-what-is-a-speed-bump)). Limits: interpreters and scripts (`python -c "import subprocess; …"`) are unseen by the
floor; the daemon RPC through a `run_command` that reads the endpoint file under the policy tier
is a residual; and a launch-time hash check of the binary against its install record is a
residual too (a manifest of the executable plus the libraries it loads). `status`,
`candidates`, `vllm status` and `cursus status` stay unfloored (`status` also runs the daily,
cached `runtime.check_update`, which downloads nothing). The daemon's `config.set` of those keys,
and `runtime.install`, `runtime.update` and `runtime.set_server`, are refused unless the caller
is a process of the user's own on the local socket.

**Implemented:** `imperium runtime install [--pack <id>] [--yes]` (and `runtime.install`,
*Install llama.cpp* in the app) installs llama.cpp's own release build from
[ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp/releases): the latest release, or,
when that cannot be read or has no build that runs here, the ref pinned in
`runtimes/llama-cpp.env` (the release Imperium was tested with). It shows the source, the build
and its size, and asks first (`--yes` approves it for a script); the app's button shows the same
before it downloads:

- **Which build.** For `runtime.llamacpp.backend = "auto"` the builds are tried best first: on
  an NVIDIA GPU CUDA 13 (driver 580 or newer), then CUDA 12 (driver 525 or newer, x64), then
  Vulkan, then the CPU build; Metal on Apple Silicon; the CPU build elsewhere. A configured
  backend (or `--pack windows-x64-vulkan`) installs only that build. On a machine with a GPU the app, `runtime.install` and `runtime.update` try only GPU builds
  (what the approval showed, so no CPU build downloads unshown); `backend = "cpu"` installs
  the CPU build there. Builds are named
  `<os>-<arch>-<backend>` and matched to the release's assets, such as
  `llama-<ref>-bin-win-cuda-13.5-x64.zip`; a CUDA build also gets its CUDA runtime libraries
  (`cudart-llama-bin-win-cuda-13.5-x64.zip`), unpacked beside `llama-server`.
- **Download and verification.** The release is read from the GitHub API, and each asset is
  downloaded through its API URL with `Accept: application/octet-stream` (the
  `github.com/.../releases/download` links have returned 504 for hours at a time). Only
  `https://api.github.com/repos/ggml-org/llama.cpp/releases/assets/<id>` addresses are used
  (checked again for each asset just before it is fetched, whatever planned the install), and
  an installed release is always a plain `b<digits>` build (it names a folder; see *Release tags* below). Every asset is checked
  against the SHA-256 `digest` GitHub publishes for it; an asset without one, or with a
  different hash, is refused and nothing is replaced. GitHub limits requests made without an account per network address. When it refuses the machine-wide llama.cpp install, try again in an hour, or from another network.
- **Release tags.** llama.cpp has named its releases in two ways, and Imperium reads both.
  Build tags (`b12900`) carry the binaries. Stable releases are now semantic versions
  (`v1.2.0`, optionally with a pre-release such as `-rc.1`), and a semver release carries no
  binaries, only a tiny `nightly-tag.txt` asset whose text is the build tag the binaries are
  published under (`v1.2.0` names `b13368`). So the latest release is read as the build it
  names: the marker asset is fetched from an official address and checked against its SHA-256
  like every other file, and the build's own release is read for the assets. Folders, the
  active build, rollback, and the packs' asset names (`llama-<tag>-bin-win-cuda-13.5-x64.zip`
  and the rest, which the new release names exactly as before) all use the build tag, so
  builds installed before the change keep working. Ordering is by build number: `newer` is
  true only when the release's build number exceeds the one in use, whichever tag form named
  it; a semver release against a build tag is ordered by the build it names, two semver tags
  by semantic-version precedence, and a release whose build cannot be found is neither
  installed nor called newer. The running build is read from `llama-server --version` in
  either form: `version: 12823 (3ab3851)` or `version: 1.1.0-dev (build 12823, commit
  3ab385146)`. `--tag <release>` on `imperium runtime install` and `imperium runtime update`
  takes either form (`b12900` or `v1.2.0`) to choose a release instead of the latest; the
  pinned release (`runtimes/llama-cpp.env`) stays a build tag and the fallback when the latest
  cannot be installed (not for a release chosen with `--tag`).
- **Unpacking.** Each archive (`.zip` or `.tar.gz`) is unpacked into a staging folder, writing
  only regular files, folders and links beneath it. A zip entry with an absolute path, a `..`
  component, a drive prefix or a NUL is refused, as is a zip symlink or any non-regular zip
  entry (a FIFO or device). In a tar, a `..` component is refused and an absolute or
  drive-prefixed name is made relative (the tar crate strips it); sparse files, devices, FIFOs
  and unknown types are refused, and a symlink or hard link is allowed only inside the tree
  (its target is neither absolute nor contains `..`). Pax global headers are accepted.
  Files keep their executable bit. Unpacking is bounded by what is actually written,
  not by sizes the archive declares: at most 8 GiB in total, 20 000 entries, and no zip entry
  over 100 MB that expands more than 200:1. An archive past any limit fails the install with
  invalid data and the staging folder is removed, so no partial build is left. A zip entry's
  compressed size, as declared, bounds its ratio check. A tar's long-name and pax headers are
  read whole but only within the total cap, and because tar entries are unpacked one at a time
  the crate's deferred handling of read-only folders is lost (llama.cpp's folders are 0755).
  The unpacked build is searched for `llama-server` without following symlinks.
- **Fallback.** After unpacking, the build is checked as in [runtime readiness](#runtime-readiness).
  A build that does not start is removed and the next one tried; one that starts but does not
  see the GPU is kept only if no later build does better. A failed download stops the install.
- **Where.** Machine-wide when it can be, so every user of the machine and other tools share
  one copy, else in the user's data folder; see [machine-wide install](#machine-wide-llamacpp-install).
  Either way the layout is `runtimes/llama.cpp/<ref>/imperium-runtime-llama.cpp-<build>/bin/`,
  with an `imperium-runtime.json` recording the assets and digests, and
  `runtimes/llama.cpp/active.json` names the release new loads use and the one kept before it;
  the first installed build of the list above, in that release, is used.

### Machine-wide llama.cpp install

Imperium installs llama.cpp once per machine, in a folder only administrators write and
everyone reads, instead of one private copy per user:

| OS | Machine-wide folder (`<machine>`) | Builds |
| -- | -- | -- |
| Windows | `Program Files\Imperium` (the `FOLDERID_ProgramFiles` known folder, never the `ProgramFiles` variable) | `<machine>\runtimes\llama.cpp\<ref>\imperium-runtime-llama.cpp-<build>\bin\llama-server.exe` |
| Linux | `/opt/imperium` | `/opt/imperium/runtimes/llama.cpp/<ref>/imperium-runtime-llama.cpp-<build>/bin/llama-server` |
| macOS | `/Library/Application Support/Imperium` | same layout; no elevated install yet (see below) |

- **Approval.** Before anything is downloaded, `imperium runtime install`, `imperium runtime
  update` and the app's *Download and install* step say where the build goes: machine-wide in
  `<machine>/runtimes/llama.cpp/<ref>` for every user, with an administrator prompt to follow
  that names the release and that folder (`runtime.check_update`'s `target` is `machine`), or
  for this user only and why.
- **Rollback only when asked.** A release older than the machine-wide build in use (the pinned
  release an older Imperium installs, say) goes machine-wide only when the user asked to roll
  that build back for every user: `imperium runtime install --rollback` (`runtime.install` with
  `rollback: true`), whose approval says *rolls the machine-wide llama.cpp back from (newer) to
  (release) ... for every user* and whose administrator prompt shows `--rollback`. Without it
  the build is installed for this user only, no administrator is asked, and the message says
  *the machine-wide build (newer) is newer*; the approval says so before anything is downloaded.
  The same rule holds when the daemon may write the machine-wide folder itself, and the elevated
  run refuses an older release without `--rollback` (exit 3). `runtime.update` and the app only
  ever install a newer release.
- **Install and update.** `runtime.install` and `runtime.update` (Imperium's own build) download,
  verify and smoke-test the build as the user, exactly as above, in
  `<data>/runtimes/machine-staging`, keeping the verified release archives. The build then goes
  machine-wide: directly when the daemon may write the machine-wide folder (it runs as an
  administrator or root), otherwise through **one** elevated run of its own executable,
  `imperium-core runtime-promote --release <ref> --pack <build> --to <machine> --archives
  <folder> [--rollback]` (the UAC prompt on Windows, whose details show that command line;
  `pkexec` on Linux). No shell runs: on Windows the program is started with `ShellExecuteExW`
  (`runas`) and each argument quoted for `CommandLineToArgvW`, from the executable's path with
  every link resolved, the exact path the check below passed for.
- **Only an administrators-only program is elevated.** Before the prompt, the daemon checks that
  its executable, the folder it is in and every folder above it can be changed only by the
  system, Administrators or TrustedInstaller (Windows: owner and allow entries; Unix: owned by
  root and writable by no one else), so no other account can replace it or plant a DLL beside it.
  Imperium installed for one user fails this (the Windows installer's default per-user mode puts
  it in `%LOCALAPPDATA%\Programs`, which the user owns): it never elevates, keeps the build for
  this user and says *machine-wide runtimes need Imperium installed for all users
  (per-machine)*. Installing Imperium per-machine (under Program Files) is what enables the
  machine-wide runtime; the installer's mode is not changed by this.
- **What the elevated run trusts: nothing from the user's side.** Its command line names only
  the release (`b<digits>`), the build (`<os>-<arch>-<backend>`), the machine-wide folder, which
  must be exactly the one it works out itself (never the `ProgramFiles` variable), and the folder
  the archives were downloaded to, plus `--rollback` when the user asked to roll the machine-wide
  build back to this older release: without it such a release is refused (exit 3), so an older
  build with a known flaw is never put in place for every account without the user asking and
  the prompt saying so (the daemon adds the flag, and logs a warning, only for a rollback the
  user asked for, never because the release happens to be older). It
  reads the release's asset list and SHA-256 digests from GitHub's API itself, over TLS with a
  client that takes nothing from the user's settings, which a program of the same account could
  change: no proxy (neither the `*_PROXY` variables nor the system setting), only the certificate
  authorities built into Imperium (never the user's or the system's certificate stores), `https`
  only, redirects only to `api.github.com` (at most three), and time limits. So behind a proxy
  that blocks direct connections, or offline, the elevated run cannot read the release (exit 6)
  and nothing goes machine-wide: the install says *the elevated install could not read
  llama.cpp's release from GitHub (it contacts api.github.com directly and ignores proxies...)*
  and keeps the build for this user only. It picks the build's
  assets from that list, copies each archive (opened without following a link at its name, and checked to be that file once open) into an
  administrators-only staging folder beside the releases while hashing it, refuses any whose
  digest differs from the release's, and unpacks the build there from those copies itself, with
  the same guarded unpacking as any install. Links in the folders above an archive only change
  which bytes are read, and those must match the release. The finished build is renamed into
  place: a build of the same release already there is kept when identical; otherwise it is
  renamed aside first, the new one renamed in, and the old one removed only then (renamed back if
  that fails), so a build whose files are in use stays whole and in use. Then `active.json` is
  switched (a temporary file renamed, so a reader sees the old or the new build) and the build
  used before is kept for rollback, at most two. It reports only an exit code (3: request
  refused, 4: an archive does not match the release, 5: could not write, 6: the release could not
  be read from GitHub, 7: the machine-wide folder is not administrators-only) and writes nothing
  into the user's folders. Back as the user, the daemon checks that the build in place holds
  exactly the files of the build it verified and smoke-tested, and that `active.json` names it.
- **Permissions.** The elevated run gives `<machine>/runtimes` a protected list on Windows
  (system and Administrators full control, Users read and run, inherited by everything below)
  and checks it and every folder above it are administrators-only before writing; on Unix
  folders are `0755`, files `0755` or `0644` and `active.json` `0644`, owned by root. Readers use
  the machine-wide builds only while `runtimes/llama.cpp` and every folder above it pass the same
  check: a machine-wide folder another account could have written is never run from.
- **Without elevation the build stays the user's.** When the prompt is declined, the user has no
  administrator rights, no prompt can be shown (no desktop, no polkit agent), Imperium is
  installed per-user, or the OS has no elevated install (macOS for now), the verified build moves
  to `<data>/runtimes/llama.cpp/` and is switched to there, and the install's message says
  *installed for this user only, not machine-wide: (reason)*. `imperium runtime install` prints
  it, and the app's runtime card shows it once the install is done. With `IMPERIUM_HOME` set (a
  self-contained home, every test) there is no machine-wide folder: nothing is read from or
  written to it.
- **Which build is used.** In each folder the build is chosen as below ([which
  `llama-server`](#runtimes)); between the two, a machine-wide build installed in an
  administrators-only folder wins over every build of the user's own, whatever its release, so
  one shared install serves every account. The user's builds are used when there is none, or
  first when the user turns on `runtime.llamacpp.prefer_user_build`. So after updating Imperium,
  the first run reads a machine-wide build as soon as one is installed and verified, and stops
  using the user's earlier copy. That copy is **not** deleted by Imperium: remove
  `<data>/runtimes/llama.cpp/` yourself once the machine-wide build works (on Windows
  `%LOCALAPPDATA%\Imperium\data\runtimes\llama.cpp`, on Linux
  `~/.local/share/imperium/runtimes/llama.cpp`, on macOS
  `~/Library/Application Support/Imperium/runtimes/llama.cpp`). An update the user installs for
  themselves after declining elevation is used only with `prefer_user_build` on (the install's
  message says so). `imperium runtime use --build` switches only the user's own builds and is
  refused while a machine-wide build is in use, unless `prefer_user_build` is on.
- **Other tools.** Any tool that accepts a path to `llama-server` or `llama-cli` can use the
  machine-wide build: read the release from `<machine>/runtimes/llama.cpp/active.json` (or the
  server path `imperium runtime status` prints) and point the tool at
  `<machine>/runtimes/llama.cpp/<release>/imperium-runtime-llama.cpp-<build>/bin/`. The path
  names the release, so after an update re-point the tool; the build before stays installed
  until the next update. LM Studio does not use external llama.cpp installs (it bundles its own
  runtimes), so it is not wired to this folder.
- **vLLM is not installed machine-wide.** On Linux the managed vLLM environment stays a per-user
  `uv` environment in `<data>/runtimes` (a Python environment is not relocatable, and installing
  it elevated would run package build steps as an administrator). vLLM has no native Windows
  build: on Windows it keeps running inside WSL2 ([vLLM in WSL2](#vllm-in-wsl2-windows-implemented))
  or a container, as before.

**Which `llama-server` is used**, in order: `runtime.llamacpp.custom_path`; an installed build
(of the release `active.json` names, else of the pinned release, else of the newest earlier
release still installed); otherwise, while `runtime.llamacpp.find_existing` is on (the default), a
`llama-server` already on this machine that starts and whose `--help` lists every flag Imperium
passes (`--kv-unified-per-slot`, `--no-cache-idle-slots`, ...). The daemon looks for one in the
background when it starts and whenever the server is changed; `runtime.status` reports it as
source `detected` and the app says so on the runtime card. Installing a build replaces it.

- **Where it looks**, one folder level deep at most (no disk is scanned): `PATH`; Unsloth's
  `~/.unsloth/llama.cpp` and a `~/llama.cpp` checkout (`build/bin/Release`, `build/bin`, `bin`);
  LM Studio's bundled backends (`~/.lmstudio/extensions/backends/llama.cpp-*/`, which ship a
  `llama-server`); on Windows winget (`%LOCALAPPDATA%\Microsoft\WinGet\Links` and
  `Packages\ggml.llamacpp*`), scoop (`~/scoop/apps/llama*/current`, its shims, and the global
  scoop), Chocolatey's `bin`, and `%LOCALAPPDATA%\llama.cpp`; on macOS `/opt/homebrew/bin`,
  `/usr/local/bin`, and `~/.local/bin`; on Linux `/usr/local/bin`, `/usr/bin`, Linuxbrew,
  `~/.local/bin`, and `/opt/llama.cpp`. Folders with many builds (LM Studio's) are read newest
  first, eight at most.
- **Unverified downloads are listed, never run.** A `llama.cpp*` checkout or unpacked release
  (`llama-b<N>-bin-*`) directly in the home or Downloads folder is only offered as a candidate
  (the runtime card's "Use detected…" list, `imperium runtime candidates`): it is not started
  with `--version`, never chosen by itself, and never preferred over an installed build. Using
  one (the card's "Use this", `imperium runtime use <path>`, or
  `imperium config set runtime.llamacpp.custom_path <path>`) sets `runtime.llamacpp.custom_path`,
  and only then is it run.
- **Which one.** Of those that start and take the flags: one that sees the GPU through the
  backend that suits this machine (CUDA on an NVIDIA GPU, Metal on Apple Silicon), then one that
  sees another GPU, then one that could not say, then a CPU-only one; among equals the newest
  build (the number in `--version`), then the first found.

**Offered when first needed, never downloaded unasked.** With local models on
(`models.local.enabled`) and no custom path, when no usable `llama-server` is installed or
found (or only a CPU one on a machine with a GPU a build supports, or Imperium's build is for
an earlier release than the pinned one), `runtime.status` lists an offer (`offers`, runtime
`llamacpp`) saying what it would download, from where (`github.com/ggml-org/llama.cpp`) and,
once a release has been read, how many MiB, and the app shows a *Download llama.cpp* button; in
a terminal `imperium runtime status` prints the same with the command that approves it
(`imperium runtime install`, which shows the size and asks). When a Hugging Face model folder
(`vllm:<id>`) is listed and no vLLM is set up, a second offer (runtime `vllm`) names
`imperium runtime vllm setup`, which prints what it needs and asks before it downloads
anything. `runtime.llamacpp.auto_install` (on by default) decides whether the llama.cpp offer is
made; it never installs by itself. A load that finds no runtime fails with *No llama.cpp
runtime yet — open Local models → Runtime to install one or choose an existing llama-server
(or run `imperium runtime install`)*, adds that Imperium does not download llama.cpp without
the user's approval, and waits only for an installation the user already started. Nothing is
offered, checked or downloaded while local models are off.

### llama.cpp updates

llama.cpp has no updater of its own, so Imperium updates it, only when the user says so:

- **The check.** `runtime.check_update` reads the latest release of `ggml-org/llama.cpp` (not
  the pinned one) from GitHub's API: at most once a day (the answer is kept in
  `<data>/runtimes/llama.cpp/update-check.json`), only while local models are on, and not at
  all with `runtime.llamacpp.check_updates` off (a user's own `force` still asks). A failed
  check is not repeated for an hour. `imperium runtime status` and the Local models page then
  show *update available: bNNNNN* with the download's size and where it would go. A check
  downloads nothing, and an update is never started by a check, by opening the app, or by a
  model load.
- **Imperium's build.** `imperium runtime update` (and the panel's *Update to bNNNNN* button,
  `runtime.update`) shows the source, the build for this machine (CUDA 13, CUDA 12, Vulkan,
  then CPU: the same order as an install, but never trading a GPU build for the CPU's), its
  size and where it goes, and asks (`--yes` approves it). It installs the latest release side
  by side under `runtimes/llama.cpp/<bNNNNN>/` (machine-wide after one administrator prompt, else
  in the user's data folder; see [machine-wide install](#machine-wide-llamacpp-install)) through the same download, SHA-256
  verification and guarded unpacking as an install (a mismatch or a missing digest refuses it
  and changes nothing), runs `llama-server --version`, `--help` (every flag Imperium passes)
  and `--list-devices`, and only then switches `active.json` to it. A build that does not start,
  lacks a flag, or does not see a GPU the machine has is removed and the next is tried; if none
  passes, the update fails and the build in use is still the one in use. Models already loaded
  keep the old build; new loads use the new one. The old build stays for rollback
  (`imperium runtime use --build <old>`, which switches back without downloading) and at most
  two builds are kept: the one in use and the one before it.
- **Who may start it.** `runtime.install`, `runtime.update`, `runtime.update_external` and
  `runtime.set_server` are answered only to a process of the user's own on the local socket (the same check as an
  extension grant, `peer::may_grant`): not an agent's shell, a mod, a paired phone, a connection
  over TCP, or a server. The desktop app makes these calls itself (`runtime_user_call`), and the
  CLI from the user's own terminal. An agent's `imperium runtime install|update|use` (a path or
  `--build`) and `runtime vllm setup` ask the person through the safety floor. What the user
  approves is a release: the daemon installs exactly that release (`release` in the call) and
  refuses when the latest has changed since the approval, and the prompt shows each file's
  SHA-256 as the release lists it.
- **A `llama-server` of the user's own** (`runtime.llamacpp.custom_path`, outside Imperium's
  folders, in a folder named like `b12823` or `llama-...`): `runtime.update` downloads the
  latest verified release into a *sibling* folder in the same parent (for
  `D:/AI-Models/llama.cpp/b12823/bin/llama-server.exe` that is
  `D:/AI-Models/llama.cpp/b12900/bin/llama-server.exe`), smoke-tests it as above, and only then
  points `custom_path` at it. The folder the user named is never written to, replaced or
  deleted, and a sibling that already exists is never replaced (the update stops). The new
  build is Imperium's own from then on: file tools never write into it and a command that names
  it asks, as for `<data>/runtimes`. A
  `llama-server` in a folder not named like a llama.cpp build has no sibling to use; the
  refusal says to run `imperium runtime use` (no path) to go back to Imperium's own build.
- **Package-manager installs** (winget `ggml.llamacpp`, scoop, Chocolatey, Homebrew): when the
  build number in `llama-server --version` is older than the pinned release's (or the server
  lacks a flag Imperium passes), `runtime.status` offers an update (`update`, action
  `package_manager`, with the command), as set by `runtime.llamacpp.update_external`: `off`,
  `ask` (the default: an *Update* button), or `auto` (run by itself, in the background, at the
  first model load of a daemon run). `runtime.update_external` runs `winget upgrade --id
  ggml.llamacpp --exact`, `scoop update <app>`, `choco upgrade llama.cpp -y`, or `brew upgrade
  llama.cpp`, only while no model is loaded from that server, and reports the output.
- **Checkouts and unpacked folders** (`~/.unsloth/llama.cpp`, `~/llama.cpp`, LM Studio's
  backends, anything else not owned by a package manager) are never modified. When one is older
  than the pinned release or lacks a flag, `runtime.status` offers *Use Imperium's build
  instead* (action `use_managed`), which installs the official build; an installed build is
  preferred over a found one from then on.

The daemon starts one `llama-server` per loaded model on a free
loopback port with `--parallel` slots over one shared KV pool, waits for `/health`, logs its output to
`<data>/logs/llama-<id>.log`, and stops it when it has been idle for `idle_unload_s` or the
daemon exits. vLLM models are supervised the same way by `vllm serve` (see the vLLM paragraph under the runtime backends); they
are planned GPU-only.

### Runtime readiness

**Implemented:** `runtime.status` runs the `llama-server` in use with `--version` and
`--list-devices` (neither loads a model) and reads the result with the hardware probe: whether
the server runs, its version, the devices it sees (`CUDA0: NVIDIA GeForce RTX 5080 ...`), whether
it sees a GPU, a one-line summary, and, when something is wrong, the problem in words with what
to do:

- no file at the path: *No llama.cpp runtime yet*; install llama.cpp's build for this machine,
  or choose your own;
- it cannot start because a library is missing (Windows `STATUS_DLL_NOT_FOUND`, or "error while
  loading shared libraries"): for a CUDA build, the CUDA runtime is missing;
- it runs but lists no GPU on a machine with one: for a CUDA build (a `ggml-cuda` library beside
  it), *llama-server can't see your GPU — the CUDA runtime is missing or the NVIDIA driver is too
  old*; otherwise it is a CPU-only build and the GPU build is suggested;
- an old build without `--list-devices` runs, and whether it uses the GPU shows once a model
  loads.

It also lists `llama-server` executables already on the machine (on `PATH`, and in
`~/.unsloth/llama.cpp` and `~/llama.cpp` build folders) so one can be picked with
`runtime.set_server`. Choosing a server or installing a build changes the executable for models
loaded from then on, without a restart (a build installed by the CLI while the daemon runs is
picked up at the next `runtime.status`, which the CLI asks for); a model already loaded keeps
its server until it unloads.

### When models load

**Implemented:** a local model is loaded only when something actually calls it. Choosing it
never does:

- **Selecting a model for a session** (the new-session composer, `session.create` with a model,
  the session's model picker → `session.control` `set_model`) only checks it without loading:
  the spec resolves, and a local model is among those the runtime found in the model folders
  (otherwise `-32004` at once). The switch is journalled and the answer is an estimate
  ([03](03-agent-engine.md#switching-models-and-compaction)) against the context the model's
  launch settings give a session. No server starts and no slot is leased.
- **The first message** sent to the session loads it: the turn's first step measures the
  conversation with the model's tokenizer and window (compacting it if it does not fit), then
  makes the call, through the supervisor as any call does. A model that cannot load (the
  runtime missing, not enough memory, the server failing to start) fails that turn with the
  reason; the session keeps working, and another model can be picked.
- **Listings and status never load:** `models.list`, `models.local`, `models.config`, the
  session footer's model select, its context meter (which shows the breakdowns turns already
  produced), onboarding's model lists, `runtime.status`, and the resource monitor only read
  what the supervisor knows.
- **Loading on purpose:** `models.test` (the *Test* button in onboarding and the Local models
  page) loads the model to send it one prompt, and `session.control` `compact` asks the
  session's model for a summary at once.

While local models are on and no default model is set, the Local models page offers the first
model that can run, with *Make default* and *Not now*; an answered offer is not made again. A
context length that was never read is listed as unknown.

**Models that cannot load.** When a local model's server exits twice running while loading, for the
same cause, the model is flagged unusable. The local model listing shows the cause, the session's
status detail shows the error, and the error names another local model to use. The flag clears when
the model loads, when its file or its settings change, or when the daemon restarts.

**Implemented (stage 2c):** one loaded local model serves many sessions at once. The daemon has
one supervisor, loaded models are keyed by id, and every session that asks for `llamacpp:<id>`
reuses the same `llama-server`. What changed is how long a slot is held:

- **A lease per model call.** An agent takes a slot immediately before each streamed request and
  releases it when the request ends, whether it succeeded or failed. Tool calls, `await_tasks`,
  waiting for the user, and usage-limit pauses hold no slot, so any number of roots asleep in
  `await_tasks` leave the slots to the sessions that are working, even on a model with a single
  slot. The model is loaded on the first call, and stays loaded as [idle unload](#idle-unload)
  says. Hosted endpoints are unaffected.
- **A token reservation.** A llama.cpp lease also reserves tokens from the model's KV pool, which
  is budgeted in tokens. The agent estimates the call's prompt: after its first call, the last
  call's exact prompt and completion tokens plus the messages added since (estimated with a 1.25
  margin and 8 tokens of chat-template overhead each); on its first call, every message and the
  tool specs the same way, plus 64 tokens for the template's frame. The supervisor reserves
  `min(prompt + max_output_tokens, context)` tokens (the whole `context` when `max_output_tokens`
  is 0, when the prompt is unknown, or on a retry) before the call, and the lease tells the agent
  to send the rest as `max_tokens`, so the server cannot generate past the reservation. When the
  prompt estimate already fills the context there is no room to cap, and the request is sent with
  no `max_tokens`, so the server's own over-context error surfaces. A reply that stops with
  `finish_reason = "length"` (or fails with "Context size has been exceeded.") is retried once,
  without a cap and with the whole context reserved, after a `Notice`; only the retry's reply is
  kept in the conversation. A call that was sent uncapped is not retried, since the retry would be
  the same request. A reply that is only [thinking](#thinking-allowance-of-local-models) is
  never retried without a cap: it is sent again with thinking off. A prompt larger than its estimate is logged as a warning, so how often the
  pool is overcommitted is visible. vLLM manages its own paged KV cache, so a vLLM lease reserves no
  tokens and carries no `max_tokens`.
- **A queue.** Calls that find every slot busy, or too few tokens left in the pool, wait for at
  most `max_wait_s` (stage 2d; default 600 s), after which the call fails. Slots go first-come,
  first-served; tokens go to the first waiting call that finds all it needs free, and a call
  that does not fit yet holds none of them, so a smaller call that fits beside the running ones
  starts at once (a root's call waiting on its subagent never starves that subagent of the
  tokens it needs). A large call may wait while smaller ones keep fitting, up to `max_wait_s`. A call is never rejected for lack of slots or pool: it queues in Imperium, per
  model. `models.local`,
  `imperium models local`, and the desktop's Local models page show each loaded model's slots in
  use and `queued` (calls waiting), and each `model_call_completed` event carries `queue_wait_ms`,
  the time that call waited for a slot or for room to load its model, not counting the load, a
  swap-out, or a slot restore (`duration_ms` and the time to first token start after it; absent
  for hosted models).
- **Slot affinity.** The supervisor remembers which agent (session and agent id) used each slot
  last. A call goes to the free slot its agent used last, whose KV cache still holds the agent's
  prompt, unless another agent has used it since; otherwise to the slot that has been free the
  longest, so the prompts used most recently survive longest. The lease carries the slot index
  and the request is pinned to it with llama.cpp's `id_slot` (also accepted on
  `/v1/chat/completions`), together with `cache_prompt: true` so only the part of the prompt the
  slot has not seen is processed. vLLM chooses its own sequences and receives neither field.
- **A prompt cache in host memory.** `llama-server` starts with `--cache-ram`, set from
  `runtime.llamacpp.cache_ram_mb` (default 8192 MiB, llama.cpp's own default) and capped to the
  RAM left in the budget once the model and every model that stays loaded beside it are counted,
  so committed RAM never exceeds the budget; `0` turns it off. The cache counts as RAM held by that
  model, so models loaded later are planned without it. When a pinned slot holds another agent's
  prompt, llama.cpp saves that prompt to the cache and restores the requesting agent's own by
  prefix, so a switch costs host memory instead of re-reading the prompt. This relies on the
  server's default `--slot-prompt-similarity` (Imperium never sets it to 0, which would skip both
  the save and the restore).

**Implemented (stage 2d): subagent-first model swapping.** On a machine that cannot hold an
orchestrator's model and its subagents' model at once, the work still runs locally: the
orchestrator, asleep in `await_tasks`, is swapped out with its context saved, the subagents run,
and the orchestrator comes back with its context restored. The daemon's one supervisor is the
memory arbiter for every session (`crates/imperium-local/src/arbiter.rs` holds the policy):

- **Who may be swapped out.** A model with a slot in use, or a call queued for one, is never
  unloaded. Agents tell the runtime what they are doing: an agent is attached to its model for
  its turn, and marked waiting while it is in `await_tasks`, while a permission request waits for
  your answer, and while a usage-limit pause runs. A loaded model is *free* when none of the
  agents that took a slot on it since it was loaded is mid-turn (all are waiting or done), and
  *claimed* otherwise. A model claimed by an agent of another session than the one asking is
  treated like one in use: **a load for one session never evicts, restarts or interrupts a model
  another session is using**, and neither does the idle timeout or a settings change; the load
  waits (up to `max_wait_s`) and goes ahead once that model's agents finish their turns or sleep.
  A claim exists from the agent's first call on the loaded model, so a load may swap a model out
  between a turn's start and its first call (or after a reload and before the returning agent's
  first call): nothing is in flight then, and the agent's first call reloads it with its saved
  slot. A model claimed only by the asking session's own agents is waited for and may be swapped
  out as described below. An orchestrator asleep in `await_tasks` may be swapped out for any
  session's load, as before: two orchestrators each awaiting a subagent that needs the memory the
  other's model holds would otherwise wait for each other. The wait for a blocking model is
  bounded by the remaining turns of the agents already in its batch (each at most
  `agents.max_steps` calls, each call bounded by its reservation), because newcomers do not join
  while a load waits.
- **When.** A model that fits beside the loaded models loads beside them. Free models are
  swapped out, least recently used first and as few as needed, only when the newcomer does not
  fit beside them, or gets more than `swap_gain` times the GPU memory once they are gone than it
  would beside them. The default, 2.0, keeps a subagent model from running mostly from RAM next
  to a sleeping orchestrator while not swapping for a small gain; 1.0 swaps whenever the
  newcomer would get more GPU memory alone, so subagents run fully on the GPU (as G14 measures);
  values below 1.0 are rejected. If
  only a claimed model is in the way, it waits for that model's agent to start waiting or finish
  its turn (an orchestrator that spawns a subagent usually starts waiting moments later), for up
  to `min_residency_s`. After that it loads beside the claimed model if it fits at all, and swaps
  the claimed model out only when nothing else fits and that model has been loaded at least
  `min_residency_s`.
- **Bounded waits.** A call whose model is in the way of models in use waits for them and then
  loads, including a model swapped out between one agent's calls, instead of failing. A call
  that needs a swap while the `max_swaps_per_min` limit is spent waits for the minute to move on
  (an orchestrator coming back to its own model keeps its turn). The waits are bounded: a model
  too big for the whole budget fails at once; with `max_swaps_per_min = 0` (swapping off), a
  model that does not fit beside the loaded ones fails at once with the same not-enough-memory
  error; and any call, whether waiting for room or for a slot, fails after `max_wait_s` (default
  600 s) with an error naming the setting.
- **Swap out with state.** Before a model is unloaded, each slot holding the prompt of an agent
  that can still come back (mid-turn, or waiting for its subagents) is saved with `POST /slots/{id}?action=save` into `<data>/swap`, which `llama-server` is started
  with as `--slot-save-path`. Files are keyed by the agent and by the model: its id, the file's
  path, size, and modification time (not a hash of the contents, which would read gigabytes on
  every load), the context, the pool size, and the K and V cache types, so a stale file is never restored. When
  the model loads again, each saved agent gets its old slot back while it is free, and its file
  is restored with `action=restore` into the slot it leased before its next request is sent; a
  failed restore only means the prompt is read again. The slots of agents whose turn is over,
  such as finished subagents, are not saved; nor is a root agent's between its turns, which reads
  its conversation again if its model was swapped out meanwhile. Models unloaded after
  `idle_unload_s` are saved the same way. If `<data>/swap` cannot be created, saving is off for
  that run (a warning is logged) and `llama-server` is started without `--slot-save-path`.
- **Cache, do not discard.** Saved files are kept up to `swap_cache_mb` of disk. Past that, the
  files of agents that can no longer come back go first; only when none is left do files of
  agents that can, the oldest of the session holding the most, so one busy session cannot push
  every other session's saved context out. Files a previous daemon run left are removed at start.
  Weights are memory-mapped, so a model swapped out recently reloads from the OS page cache.
- **Batch by model.** Calls for a model that is not loaded wait in arrival order, so priority
  ages with waiting time, and only the earliest may load. A loaded model keeps serving the agents
  already in its batch (those that took a slot since it was loaded), but a new agent joins only
  while no earlier call for another model is waiting. Three sessions' subagent tasks for one
  model therefore run in a single load, and an orchestrator that wakes is served right after the
  batch ahead of it.
- **No thrashing.** Loads and unloads run one at a time (they contend for the disk and the PCIe
  bus); a call that arrives mid-swap waits its turn. A swapped-out server is stopped and its
  process has exited before the next model starts. A launch that fails quickly (the process
  exits or does not start) is tried once more; one that ran out the 600 s load timeout is not.
  At most `max_swaps_per_min` swaps happen per minute; beyond that, calls that need a swap wait
  (see bounded waits), and the router treats such models as unavailable so new tasks go to the
  next suitable row.
- **The prompt cache yields.** When a model is swapped out only because another model's
  `--cache-ram` took the RAM it needs, the newcomer's cache is sized to leave room for it to come
  back without its cache, so after one restart both stay loaded with smaller caches instead of
  taking turns.
- **Visibility.** Every client receives `model.residency` for every move with its reason (see
  [the residency controller](#residency-controller-implemented)), and `model.swapped_out` and
  `model.swapped_in` notifications
  (`ModelSwap`: `model_id`, `seconds`, `bytes`, `slots`, and a `reason`: `room`, `idle`, `config`,
  `grow`, `shrink`, `promote` or `request` (`models.unload`) out, `swap` or `restore` in). Out counts the slot bytes written and the time to save and stop; in
  counts the memory taken and the time to start, and `slots` is how many saved slots wait for
  their agents.

- **Background work ranks below yours (stage 2g).** Sessions a schedule or a project agent started
  ([14](14-projects-and-automation.md#quiet-periods)) make their local calls as `background`; yours
  are `interactive`. A background call never takes a place in a model's slot queue ahead of yours:
  it waits outside the queue until no call of yours is queued for that model, and background calls
  among themselves keep arrival order. Your call for a model that is not loaded loads it before a
  background call that arrived earlier, whatever the model. A background call never swaps out a
  model one of your calls used within `load.interactive_hold_min` (default 5 minutes) or holds now,
  and it makes no progress at all while the daemon's load view reads `saturated`. Waiting for these
  reasons does not count against `max_wait_s`, which keeps bounding every other wait. A model only
  background calls used is evicted like any other.

Not done in stage 2d: per-session ceilings on slots and on `--cache-ram` (llama.cpp manages its
prompt cache itself); shrinking the `--cache-ram` of a model that is in use or claimed, which
needs a restart of its server (only free models give their cache up, by being swapped out); the
longest wait per session; swap events in the desktop's Models panel; and the measured run on a
16 GB GPU.

**One KV pool, slots, and no global cap.** Each llama.cpp model is started with
`--ctx-size <pool_tokens> --kv-unified --parallel <slots> --no-cache-idle-slots`, plus
`--kv-unified-per-slot <context>` when `context < pool_tokens`. `context` is what one session may
use; `pool_tokens` is the KV cache all slots share, and the memory planner counts the KV cache
once, for the pool (`kv_bytes_per_token × pool_tokens`), whatever the slot count, so slots no
longer multiply memory. `--no-cache-idle-slots` keeps an idle slot's cells until the pool runs
short, so the swap-out save still finds the slots of agents asleep in `await_tasks`; under pool
pressure llama-server purges idle slots anyway, and an agent whose slot was purged reads its
prompt again on return (the pinned-slot switch above is a separate path and still works). There
is **no global cap** on sessions using local models: the per-model `slots` (default the larger of
16 and `runtime.llamacpp.parallel`; also written `max_slots`) is how many calls one server decodes at once, not an admission
limit, and calls beyond it queue in Imperium, first come, first served. Every setting can be set
per model, in
`[runtime.llamacpp.models."<id>"]` or from the desktop's model settings dialog
([10](10-configuration.md#layers)): context, pool, slots, K and V cache types, flash attention, a
cap on GPU layers, the wait cap, `max_output_tokens`, and extra arguments. Changing the settings
of a loaded model restarts it once it is free (swap reason `config`); a newcomer waits for the new
shape while the model's batch carries on. Changing settings never waits for a load or an unload:
the model is marked stale and a background task restarts it when no call lease, queued call or
claim of any session remains. `max_wait_s` and `max_output_tokens` only shape waits and
reservations, so they apply to a loaded model without a restart. A load starts its server with the
settings in effect when it was planned; if they change while it loads, the new server serves the
call that loaded it and then restarts the same way. A `config` restart saves only the slots its
new server can restore (same context, cache types and, when fixed, pool); the others are read
again.

**Implemented: the most context each agent can use, reserved as it is used.** llama.cpp reserves
the whole KV cache (`--ctx-size`) when the server starts and cannot grow it in place. Reserved but
empty cells cost VRAM capacity, not memory bandwidth (attention reads only the filled cells), so
what Imperium keeps small is the reservation, while each agent may use as much context as the
model and the machine allow (`imperium-local/src/context.rs`):

- **The ceiling** (`context`, what one agent may use and what compaction is planned against) is
  the least of what the model was trained for (its header's `context_length`), the configured
  limit, and the largest pool that fits on an empty machine beside the weights. While every layer
  fits on the GPU, only pools that keep them all there count, so context never pushes layers off
  the GPU; a model already split between GPU and RAM may use what fits in both. The fit is
  estimated with the planner's KV size per token at the model's cache types, against the budget
  measured when the daemon started. `runtime.llamacpp.context` and the per-model `context` are
  `"auto"` (the default: no limit of their own) or a number of tokens. A model whose header does
  not say what it was trained for gets an `auto` ceiling of 32,768 tokens. The ceiling never
  drops below a working context of 8,192 tokens (or the configured context, if smaller).
- **The pool** starts at the ceiling by default (`runtime.llamacpp.initial_pool = "auto"`): one
  agent never makes it grow, so a long conversation never restarts the model (a pool cut to fit
  beside other loaded models is the exception until it is next loaded). With a numeric
  `initial_pool` it starts there (with a fixed context, `context × parallel` if that is smaller;
  never more than fits), or at what the call that loads the model needs: its prompt estimate plus
  `max_output_tokens`. One agent may use all of it, up to the ceiling: `--kv-unified-per-slot` is
  only passed when the ceiling is below the pool. When a call's prompt and reply no longer fit (or
  several agents together fill the pool, which may grow past one ceiling to what fits), the model
  is marked to grow: no new call takes a slot on it, and as soon as the calls running on it are
  done it restarts (swap reason `grow`) with the pool doubled until the calls fit, rounded up to
  1,024 tokens and capped at the ceiling (one agent) or at what fits (several agents). The
  restart always starts the grown pool, with an `auto` start too, and a growth that would
  restart the model with the pool it already has is never flagged. The calls running on it get
  30 seconds to finish: a call may take any time (a slow reply, or one whose agent waits on a
  call the growth holds back), so past that the growth is called off, the model keeps its pool
  and takes calls again (a call that does not fit waits for tokens like any other), no new
  growth is flagged on that server for 5 minutes, and the residency log records a failed
  `resize_pool` saying so (a `ResizePool` the controller asked for included). Unlike a `config` restart this does not wait for
  agents to finish their turns, since the agent that needs the room is mid-turn itself: the slots
  of agents that can come back are saved and restored into the larger pool (the slot key leaves
  out a pool that grows), and a slot that cannot be restored is read again. A model that is
  unloaded (idle, swapped out for room, or `models.unload`) gives its grown pool's memory back once
  the sessions that needed it are done; what the next load starts with is under
  [idle unload](#idle-unload). A fixed `pool_tokens` never grows and caps the ceiling.
- **Weights on the GPU first (fix: keep weights on GPU by shrinking the KV pool instead of
  offloading layers).** On a discrete GPU the KV memory gives way before the layers do: when the
  weights and the runtime overhead fit in the VRAM free at start, the ceiling and the pool are cut
  to the tokens left beside them, never below 8,192 tokens (or the context, if smaller). This also
  applies to a pool fixed with `pool_tokens`: one that does not fit is cut to what fits (logged,
  `pool_clamped` in `models.local` and `models.config`, a warning in the model settings dialog),
  and `--ctx-size` and `--kv-unified-per-slot` use the cut pool, rather than offloading most
  layers to the CPU as before (a pinned `8 × 40960` pool of a 4B model on a card with 8 GB free
  used to start with 5 of 36 layers on the GPU; it now starts with all 36 and about 133k
  tokens). Only when the weights and that minimum do not fit are layers split between GPU and
  RAM; the pool then takes no layer from the GPU that a working context of 65,536 tokens (or the
  model's own, if smaller) leaves there, unless a `context` or `pool_tokens` is set.
  `max_gpu_layers` and a CPU-lane pin are respected (the pool then fits what
  those placements leave). Two parts of a model are planned where llama.cpp really puts them:
  the per-layer token embeddings (`per_layer_token_embd`, an input table that can be a third of
  the file) count as RAM, never as VRAM, and the recurrent state of a hybrid mixture-of-experts
  model counts once per slot when its header gives `full_attention_interval` and the `ssm.*`
  sizes (other hybrids are not covered). A load that has to cut the pool below what the model was sized for says
  so in its `model.residency` event (*cut from N to fit the memory free now*).
  A server that runs out of GPU memory as it starts is not started the same way again: the model
  is planned with 1 GiB of GPU memory left free, then 3 GiB (experts go to RAM, the pool is cut, or
  layers leave the GPU), and what worked, never more than 3 GiB, is left free in later loads. It
  does not count as memory the model holds, and the next load does without it an hour later, or once
  the GPU has got as much more, or when the model's settings or file change. A benchmark's measured factor corrects only the memory it was measured
  against; one stored by a version that counted those parts of the model otherwise is ignored for
  such a model until it is measured again. The Local models page shows the layers on the GPU (*36/36 layers on
  GPU*) and says when the rest run on the CPU.
- **Mixture-of-experts: experts first, then context (MOE-PERF/S1a, `moe_context_policy`).** The rule above holds for a dense model, whose layers all stay on the GPU. For a MoE model "every layer on the GPU" is true even when `--n-cpu-moe N` leaves the experts of the first `N` layers in RAM, and every expert layer left there is CPU work on each token. Growing the pool therefore costs experts, not layers: on the owner's card the logged loads of Qwen3-Coder-30B-A3B (`loading local model`, 15-16 December) show `cpu_moe_layers=48` (every expert in RAM) at pools of 102k to 111k tokens and about 16 tokens per second decoding. Each expert layer is worth about 3,600 tokens of KV on that model. The per-model setting `moe_context_policy` chooses: `context` (the default, for a long memory) lets the ceiling grow as far as all layers stay on the GPU, spilling experts to make room; `speed`, for users who prefer decode speed, stops the ceiling where the next token of context would move another expert layer to RAM beyond the split at 65,536 tokens (`moe_fit::MOE_MIN_CONTEXT`, capped by the model's own context). On a card where 65,536 tokens do not fit with the layers whole, `speed` holds nothing back and gives what `context` gives. The context is one pool shared by every slot (agents share it), so the floor is the pool, not each agent's share. An explicit `context` or a fixed `pool_tokens` always wins over the policy and is never clamped by it. Planned, not measured, from planner fixtures (15 GiB free VRAM, 40 GB RAM): Qwen3-Coder-30B-A3B Q4_K_M ceiling 150,964 tokens with 48 expert layers in RAM under `context`, against 68,344 with 25 under `speed`; Qwen4-35B-A3B Q3_K_M 262,144 with 19, against 79,564 with 9 (see the `moe_fit` tests). The fixture is optimistic: the owner's logged Qwen3-Coder loads put all 48 layers' experts in RAM at 106k, where the fixture says 37. Measured on the owner's RTX 5080 (llama-bench b12180, `-ngl 99`, 64 generated tokens, empty context, 2 runs, high variance): Qwen3-Coder-30B-A3B Q4_K_XL decodes 30.5 +- 7.2 tokens per second with `--n-cpu-moe 48` (what the planner chose at a 106k pool) and 54.7 +- 13.5 with 25 (the `speed` split at 68k). This measures the expert split only, not the daemon with a loaded context; GPU and CPU utilisation and the end-to-end run under the daemon are not recorded yet. Planned, not measured, for the 35B hybrid model of #876 (Q3, 41 layers) on a 16 GB card with 13,110 MiB free, with every layer on the GPU either way: `context` gives a pool of 411,622 tokens with the experts of all 41 layers in RAM, `speed` one of 82,939 tokens with the experts of 18 of them on the GPU. The desktop model settings dialog has no row for it yet (set it in the config file or through `models.config`).
- **Balanced: the whole window, and only the memory that is used
  (`moe_context_policy = "balanced"`).** Agents plan with the window `context` gives, before a
  load, after it and through every change of the pool; what moves is the pool the server
  reserves. It starts at a working size, grows when one call needs more, and gives the memory
  back to experts while nobody uses the model. The policy counts for a llama.cpp model with
  `context`, `pool_tokens`, `initial_pool` and `cpu_moe_layers` left to Imperium, on a machine
  with exactly one GPU of 2 GiB or more and memory of its own, whose layers all fit the GPU
  beside the whole window while some experts do not. Everything else (a dense model, one that
  fits whole, the CPU lane, unified memory, vLLM, a tuned profile or a tuning run) is launched
  as under `context`.
  - *Start.* The largest pool up to 131,072 tokens that keeps at least three quarters of the
    expert layers a pool of 65,536 leaves on the GPU, then as many tokens as cost no further
    expert layer (`moe_fit::balanced_pool`). Planned, not measured: the 35B model above starts
    with 138,195 tokens and 15 of 41 expert layers on the GPU, for a window of 411,622. A model
    loaded for a call that needs more starts with a quarter more than that call needs: a history
    of 200,000 tokens loads it once, with about 266,000. Calls that arrive while it loads are
    counted before the load is planned, and do not change it after.
  - *One call larger than the pool* restarts the model with at least twice the pool. The running
    calls finish first; everyone else waits outside the queue meanwhile, **also calls that would
    fit**, because llama-server cannot resize its cache while it runs. The running calls get 30,
    60, 120 and then 240 seconds; for 15 seconds between these every call is let through, since
    a running call may be waiting for one that is held back. The call itself never runs on the
    pool it does not fit. **Limit:** beside replies that run past all four attempts it waits its
    `max_wait_s` (600 s by default) and fails with a message that says so; the conversation is
    kept, and sending the message again starts over.
  - *Several calls that fit one by one but not together* never restart it. They queue for tokens,
    and a call that has waited 60 seconds gets its turn: nobody else takes tokens during the
    same four attempts.
  - *While the model is idle* (no call, nothing queued, no agent in a turn, and at least 3
    minutes before its idle unload) its pool moves at most once in 30 minutes: up after 2
    minutes, when a conversation of the last hour has filled more than 7/8 of it, so that its
    next message does not wait for the growth (not when no pool that fits now would hold that
    conversation); down after 5 minutes, when the pool is at least
    10 minutes old and a smaller one puts at least a quarter and at least three more expert
    layers on the GPU. A shrink keeps twice the largest call of the last hour whose session has
    not ended, so it is not undone by the next message. **Limit:** a message sent during such a
    reload waits for it (the session shows the model loading, or its memory growing).
  - *Another model beside it gives way first.* A call that needs a larger pool counts the memory
    of every loaded model nobody generates on, and what the local whisper holds: they are
    swapped out (or asked to let go) before any window shrinks, under the usual
    [residency rules](#residency-controller-implemented). The same holds when the model is loaded
    for a waiting call: its pool is not cut below what that call needs while an idle model could
    make the room. When the pool is cut to fit beside an idle model because the waiting call fits
    there, the window stays whole: the idle model gives way at the call that needs more. A model
    that is generating stays, and growing ahead of a call that has not
    come swaps nothing out.
  - *When a larger pool is not to be had*, because another program or a generating model holds the
    GPU memory or a larger pool did not start, **the window really is smaller**: it is the pool
    there is, the agents compact to it, and each is told once, in a turn run by a Ratio harness as
    in any other: "The context window of X is now N tokens (was M), because of the memory free
    now." The memory is looked at again after a minute, and the
    same notice tells of the window coming back. A size that did not start is not tried again
    for an hour or until the model's settings change; the model goes back to the last pool that
    ran, the waiting call goes on, and the failure does not count towards calling the model
    unusable. A larger pool whose start loses the GPU, or is the third crash within a minute,
    pauses the model as any such start does. Nothing is started again by itself then, and the
    user's test begins with the last pool that ran.
  - *A call that is cancelled* while the model drains for it takes the growth with it: the model
    keeps its pool and takes calls again at once.
  - *A prompt the server refuses* at the size of the pool (the estimate was too low) is sent
    again once with the size the server counted, which grows the pool; nothing is compacted. The
    [local API](#openai-compatible-local-api-implemented), which only estimates its prompts, does
    the same. A refusal at the window compacts as before. The context breakdown shows the window
    (`context_window`) and the server's pool (`allocated_context`) as separate numbers.
  - The log has a line at every sizing, growth, fallback and load (`sized the balanced KV pool`,
    `loaded with a balanced KV pool`) with the pool, what it was sized for and the seconds;
    `model.residency` events carry the reasons.
- **Slots are not reservations.** With `--kv-unified` every sequence takes cells from the one
  pool as it needs them, so `--parallel` itself costs almost nothing (a little per-slot state).
  Models start with a high slot ceiling (`slots`, also written `max_slots`, default the larger of
  16 and `parallel`), the per-slot cap (`--kv-unified-per-slot`) is the context ceiling, and the
  pool is never sized as slots × context: it follows demand. The most it may grow to
  (`pool_max`) is what fits beside the weights, at most every slot at the full context.
- **Growing with the work.** Besides one call that does not fit, a call that fits but finds the
  pool filled by the others' reservations (the high-water mark: it would have to wait) grows the
  pool, by doubling, towards `pool_max`, the same way: between calls, slots saved and restored.
  So the pool follows how many agents work at once. A full pool that cannot grow makes new calls
  wait their turn; llama-server itself purges idle slots' cells when the pool runs short.
- **Shrinking and growing back (elastic pools).** A grown pool is reserved memory, so the
  residency controller (`imperium_local::elastic`, looked at every 15 s at most) shrinks one
  that stays nearly empty, and grows one that was cut to fit beside other models once they are
  gone. Fill is read from the server itself: the supervisor asks each llama-server's `/slots`
  on its own loopback port (all servers at once, one second at most each; nothing leaves the
  machine) and adds up the tokens its slots hold (`n_prompt_tokens`). The pinned build (b12180)
  has no KV usage metric on `/metrics` (`llamacpp:kv_cache_usage_ratio` is gone; its gauges are
  throughput, requests and busy slots), so `/slots` is the closest count. That field is the
  slot's cached sequence, which the server clears together with its cells (an erase, a purge
  when the pool runs short, a failed decode) and keeps while they stay (an idle slot keeps its
  cache; `--no-cache-idle-slots` keeps idle slots from being moved out). A slot reports it only
  once it has run a task since the server started, so a slot filled by a restore and not used
  since counts the tokens that restore read instead, until it is erased. Cells shared between
  slots are counted once per slot, which can only overstate the fill. The fill counted is the
  larger of that and the share of the pool the running calls have reserved, so a server whose
  `/slots` cannot be read is judged by its reservations alone (the source is logged at debug
  level).
  - *Shrink* when the pool is above its starting pool, no call runs or waits on the model, no
    agent is mid-turn on it (between its calls), the fill has stayed below a quarter for 5
    minutes without a break, and the pool has had its size for at least 10 minutes (since the
    load, a growth or a shrink). It restarts (swap and `model.residency` reason `shrink`, slots
    saved and restored as for a growth) with at most half the pool, the least that keeps the
    fill at or below half, never below the starting pool, and is loaded again at once with the
    smaller pool: a shrink never unloads the model, and the reload does not count as use (the
    `idle_unload_s` countdown still runs from the last real call). No shrink while the model is
    due to idle-unload within 3 minutes: the restart would only put off an unload that is
    coming anyway (with `idle_unload_s` at 0 a model unloads once idle, so it never shrinks). A
    model in use, claimed by
    an agent mid-turn, or a shrink asked while another model loads or unloads is refused
    without changing anything, so no call is held back for it: it is looked at again later.
  - *Hysteresis.* The thresholds do not meet: a shrink starts below 25 % and a halving lands
    near 50 %, well under the 75 % at which a pool counts as busy, so a pool at the boundary does
    not shrink and grow in turn; a fill that crosses 25 % even for one look starts the 5
    minutes over; several halvings are 10 minutes apart. A call that needs more still grows the
    pool at once, as before.
  - *Grow back* a squeezed pool (below) when the room beside the models loaded now (the loader's
    own placer, on the memory the other loaded models leave; never on memory they hold, so a
    grow-back never swaps another model out) is at least one step larger than the pool, the
    model has work (fill at or above 75 %, or a call queued), and the pool has kept its size for
    a minute (10 minutes after a growth that did not take). It restarts with the pool it would be
    loaded with now (swap reason `grow`): the queued call restarts it, or with none queued it is
    loaded again at once.
  - A model under the `balanced` policy (above) follows that rule instead of its fill, which
    counts the slots of sessions that have ended.
  - The thresholds are constants in `imperium_local::elastic`; no setting changes them. A pool
    fixed by `pool_tokens`, and vLLM's own cache, are never resized this way. A model that is
    unloaded or has its pool shrunk is remembered with the pool it needed ([idle unload](#idle-unload)).
- **Several models in parallel.** A model loaded beside others gets its weights on the GPU first
  and the KV pool from the VRAM left (the arbiter places it with the memory the loaded models
  hold already deducted): when its pool would push layers off the GPU, the pool is cut to fit,
  down to a working context, rather than offloading layers, and the model is marked squeezed (its
  agents' ceiling is then its pool, and no call grows it; it grows back when the models beside
  it leave, see above). Only when its
  weights and a working pool do not fit beside the loaded models do the usual choices apply:
  swapping a free model out, waiting, or partial offload as a last resort. The arbiter, use
  claims and KV pool code are the same; nothing runs beside them.
- **Why a call waits.** While a model call waits for a local model the agent emits
  `local_model_waiting` (`agent_id`, `model`, `reason`, `slots_in_use`) each time the reason
  changes: `loading`, `growing_pool`, `kv_room`, `slot` (every slot of the model is busy; it also
  carries `slots_in_use`, how many calls hold one, and is sent again when that count changes
  while the call waits), `other_model` (another model's calls come first, or it
  must unload to make room), `making_room` (models in the way finish before they give way, so
  the call does not run on the CPU), `saving_context` (the contexts on a model swapped out for
  it are saved), or `restoring_context` (its own context, saved while it waited, comes back).
  The CLI prints it (*waiting for a context slot: 3 in use*), and the desktop shows it in the
  waiting status line ([07](07-desktop-ui.md#waiting-status-line-implemented)). `slots_in_use` is
  read from the supervisor's own count (`LocalModels::slots_in_use`), nothing is asked of the
  server.
- **What the lists show.** `models.local` rows carry the loader's own estimate for each model
  under its settings (the same placer and pool sizing, beside the models loaded now, against the
  budget now, which the residency controller refreshes): layers on the GPU (`gpu_layers` of `layers`), `vram_bytes`,
  `ram_bytes`, the context ceiling and the starting pool; a loaded model reports its live
  values instead. They are recomputed on every listing, so a saved setting shows at once.
- **Why not a llama.cpp fork.** llama.cpp allocates the KV cache when it creates the context,
  and the unified pool already hands out cells per sequence, so dynamic slots need no engine
  change; only growing the cache in place would, which means maintaining a fork against a fast
  moving upstream. Restarting between calls with the slots saved and restored gets the same
  result at the cost of a server start per doubling; an in-place resize remains a possible later
  option.
- **Memory savers.** The K and V cache types can be set per model (`cache_type_k`,
  `cache_type_v`; `q8_0` about halves the KV cache of `f16`, and a quantised V cache needs flash
  attention on or `auto`). The ceiling is computed at those types, so `q8_0` roughly doubles the
  context that fits.

A growth restart reads the prompts of agents whose slots could not be restored again, and costs a
server start; doubling keeps restarts to a few per session. Not measured on hardware yet: the
restore of a slot into a larger or smaller pool, the compute buffers llama.cpp allocates for
large contexts (the planner's context-aware overhead is a conservative estimate that calibration corrects), and how closely the slots'
token counts track the cells in use on real workloads (an unreadable `/slots` leaves shrinking
to the reserved tokens).

**Implemented: KV residency and the GPU rule.** What sits on the GPU follows who is working, at
the grain of one agent's slot as well as one model:

- **The GPU rule.** No agent runs on the CPU alone while no other agent is generating, so every
  agent gets a turn on the GPU. A call that would run on the CPU, or split across GPU and RAM,
  beside the loaded models while none of them has a call running makes everything not
  generating give way: idle models, models of agents mid-turn between calls, and models of
  agents waiting. Their slots are saved first. `min_residency_s` and the swaps per minute do
  not hold this up; `max_swaps_per_min = 0` still does, and so does a model the user used
  lately when the newcomer is background work. CPU or partial placement is allowed in two
  cases: while another agent generates on the GPU, or when the model cannot fit an empty GPU
  (it then gets the most layers it can). A newcomer also never takes fewer GPU layers than it
  would get once idle models gave way (the `swap_gain` comparison now only breaks ties
  between placements with the same layers on the GPU).
- **Checked at every call.** When a call starts on a loaded model that runs partly or wholly on
  the CPU while nothing generates anywhere, and it would get more layers on the GPU once the
  models not generating gave way, the model is not used as it is. A warning is logged and it
  restarts between calls (swap reason `promote`, wait reason `making_room`) to be placed again.
  So an agent that ran on the CPU beside a generating one moves to the GPU at its next call
  once that agent is done.
- **Waiting agents give up their cells.** While an agent waits (for its subagents in
  `await_tasks`, an approval, an answer) and another agent takes a slot on the same model, the
  waiting agent's slot is saved to the slot files and its cells are freed
  (`POST /slots/{id}?action=erase`), so its subagents use the GPU pool. Its next call restores
  the prompt before it is sent (`restoring_context`). A session the user stops releases its
  agents' slots at once (`LocalModels::suspend` at the safe point where each halts). When an
  agent goes on, after Resume or after a steering message wakes the root, the engine
  (`ensure_resident`) checks `LocalModels::suspended` and calls `LocalModels::resume`, which
  restores the context ahead of the next call with a near-empty interactive call (`resume`). That loads the model if it was swapped out and
  puts the agent ahead of idle subagents. A waiting agent was already no claim on its
  model, so a subagent on another model that does not fit beside it swaps it out (slots saved)
  rather than running on the CPU, and it comes back with its slots restored when it resumes.
- **The critic.** A CPU-lane model (`placement = "cpu"`) runs on the CPU beside the agents
  generating on the GPU. When an agent of its own session is waiting on it, nothing generates,
  and no other session is working, it is placed on the GPU for that load. The waiting root's
  model gives way (slots saved) and comes back with its context restored when the root
  resumes. When another session is working it stays on the CPU lane.
- **Order.** Calls running now are never interrupted; an agent that resumes comes back on its
  next call (restoring its context, loading its model if it was swapped out); subagents and
  other newcomers take what the idle and waiting leave. `min_residency_s` and the swaps per
  minute still damp swapping between agents that are all working.

Not done yet: a resuming root does not jump the queue of a model whose slots are all busy; a
waiting agent's slot is only suspended when a free slot permit lets it be taken (with every
slot busy, llama-server may reuse it and its prompt then comes from the prompt cache or is read
again).

### Residency controller (implemented)

**Implemented:** `imperium-core` owns every decision about which local models
and KV caches are in memory; the `imperium-local` supervisor carries them out and decides
nothing on its own. The controller (`crates/imperium-core/src/residency/mod.rs`) is a plan → actions
loop over one vocabulary (`imperium-local::residency`): actions `load`, `unload`, `save_slot`,
`restore_slot`, `resize_pool` and `set_budget`, each with a reason.

- **The plan loop.** Whenever the supervisor signals a change (a slot freed, an agent waiting or
  going on, settings changed) and at least every 15 s, the controller reads the loaded models
  and plans: a model whose settings changed restarts once no slot, queued call or mid-turn agent
  of any session holds it (`config`), and an idle model unloads (`idle`) as
  [idle unload](#idle-unload) says; at most every 15 s it also measures the KV pools and resizes one that stayed nearly
  empty (`shrink`) or that was squeezed and has room again (`grow`), see
  the elastic pools item under the one KV pool. The supervisor executes each action (`Supervisor::execute`) and refuses one that would
  move a model or slot in use, or an idle unload of a model used again since it was planned. The
  supervisor no longer runs an idle-unload timer or a settings-restart task of its own.
- **Hardware-Lock knows what stays resident.** While a model is loaded the daemon keeps one
  *external holder* record for its server in the Hardware-Lock folder
  (`~/.claude/hardware-lock/v2/external/imperium-<pid>.json`, or under
  `IMPERIUM_HARDWARE_LOCK_ROOT` when Hardware-Lock has its `lockRoot` option set), labelled
  `imperium runtime: <model> resident`, with the model's VRAM and, when it is offloaded to the CPU,
  its RAM, in MiB (`crates/imperium-core/src/runtime_lock.rs`). The record is keyed to the server's
  process id: Hardware-Lock counts it as a lease while that process runs and deletes it once the
  process is gone, so a crash never strands VRAM, and the daemon removes it on unload. It is rewritten
  when the model's memory changes and is best effort: with no Hardware-Lock folder nothing is
  written, and a failure never fails a load. **An agent task on an already-resident model asks the
  lock for `gpu` compute only** (for example `amounts: { gpu: 50 }`), not `vram`: the memory is
  already granted to the runtime, and asking for it again counts it twice and queues the task behind
  its own idle model. Ask for `vram` only for memory the task adds itself, such as a model the
  runtime does not hold.
- **Calls ask it.** A call whose model is not loaded asks the installed `ResidencyPolicy` what to
  swap out. The controller installs `CorePolicy`: the arbiter's rules above (never a model in
  use, the GPU rule and the critic exception, `min_residency_s`, the swaps per minute,
  `swap_gain`), with every eviction logged and reported with why it gave way. Waiting agents
  yield their KV cells to an agent on the same model through the policy too
  (`ResidencyPolicy::yield_slots`). What a call in flight needs it still does at once, as
  before, because the call is waiting for it: load its model, restore its saved context, and
  restart a pool that must grow or a model the GPU rule moves to the GPU, the restart now made
  by the first call waiting for the model once its running calls are done instead of by a
  background task.
- **Resume.** An agent that goes on after waiting (subagents done, a steering message waking
  the root, Resume after a stop) calls `LocalModels::resume`, which loads its model if it was
  swapped out and restores its context ahead of its next call, as the user's work, reported as
  `resume`. A stopped session's slots are saved as `stopped`.
- **A save comes before the restore that reads it.** A waiting agent's slot is saved (`yield`,
  `stopped`) with its save marked in flight; the agent's next call on that model waits for the
  save to finish (*Saving context*) and then restores what it wrote, so it never restores an
  older save over context it built since. A yield planned while the agent waited is dropped if
  the agent has gone on before the save starts.
- **Titles never load a model.** A session title asks for a slot with
  `LocalModels::acquire_loaded`: the supervisor hands out a slot only on a model loaded as it
  is, and answers `AcquireError::NotLoaded` (never loading, restarting, growing or moving the
  model) when it was swapped out between the title's check and its call. The title then falls
  back to the first message's first words.
- **A crashed server is recovered.** The supervisor asks each server whether its process has
  exited (`Server::exited`, a non-blocking `try_wait` on the child). A call that finds its
  model's server gone takes no slot on it and waits; the controller (on that signal or its next
  look) unloads it with reason `crashed` (`detail` says how it ended), whoever held it, since
  nothing can be saved from a dead server; the waiting call, or the next one, loads it again. A
  model that crashes again within 10 minutes stays down before it is reloaded.
  The first crash has no delay. The next waits 5 seconds, then the delay doubles
  up to 5 minutes (`ResidencyPolicy::crash_backoff`).
  A reported graphics device loss or three GPU server crashes in one minute pause
  automatic loading. That window includes crashes before the server is ready when
  there is no startup diagnostic. Paused models are skipped as draft models.
  An inference stream can report device loss after
  sending part of its answer. The model row and calls asking for it show why.
  Once the GPU is ready, choose **Test** in Local models or run
  `imperium models test <model>` from your own local terminal. A successful start
  clears the pause and updates open desktops.
- **Server operator recovery.** The daemon keeps pauses across restarts in
  `gpu-recovery/paused.json` under its data directory. Once the GPU is ready,
  stop the service, remove only the matching `model_id` entry from the JSON
  file’s `paused` array. If `gpu-recovery/clearing.json` contains the same model,
  remove the matching entry from its `paused` array too. This second file keeps an
  interrupted clearance paused. Start the service with the same data volume.
  Keep both files' versions, private permissions and all other entries. A restart
  alone leaves the pause in place. On Windows the daemon uses the journal only when no
  other account can change it, or swap one of the folders above it. Entries for SYSTEM,
  Administrators, the daemon account and the packaged apps it runs are normal, and so
  are other accounts' read rights. A journal that fails this check, or cannot be read,
  never stops models from loading: the daemon logs the cause once and keeps pauses in
  memory until it restarts. The pause message says when a pause was not saved. If a
  successful **Test** cannot be recorded, the model loads, but the old entry can pause
  it again after a restart. Restore journal access while the service is stopped.
  The journal is
  protected from agent file tools and OS- or container-isolated commands.
  An operator with data-volume access, and code already trusted to run with the
  daemon account’s unrestricted filesystem rights, can edit it.
- **The budget follows the machine.** Every 30 s the controller reads the free VRAM (and, while
  no model is loaded, the available RAM) the way the start did, `[hardware]` overrides included,
  and moves the budget when it changed by 512 MiB or more. A reading taken while a model loads or
  is swapped out is dropped and taken again on the next look, since the leaving server still holds
  memory no loaded model accounts for. VRAM is what is free plus what the
  loaded models hold, so memory another program takes (a training run, a game) or gives back is
  planned around. RAM is not read while a model is loaded, since weights are memory-mapped and
  prompt caches fill lazily; a reading with no GPU where the start found one keeps the VRAM
  budget. Context ceilings stay sized against the memory measured at start (a pool that does
  not fit the live budget is cut, as beside other models), so a budget change never makes a
  loaded model stale.
- **Rebalancing the GPU offload.** A server's `--n-gpu-layers` is fixed when it starts, so a
  model that started while other programs held the VRAM would keep layers on the CPU for good.
  Every 30 s, and whenever the loaded models or the free VRAM change, the controller asks the
  supervisor to plan again (`Supervisor::rebalance_gpu`, `runtime.llamacpp.gpu_rebalance`, on by
  default): for each running llama.cpp model it runs the same planner a load uses, beside the
  other loaded models, on the current budget (free VRAM plus what the model already holds). If
  that puts every layer on the GPU, or at least a quarter more layers than it runs with, and
  the KV pool does not shrink (a smaller one is taken from no layer on the GPU at all, or for every
  layer with 65,536 tokens or room for the largest call of the last hour, and never one that call
  does not fit), the model is upgraded: new calls wait (*making room*) while its
  running calls drain, for at most 60 s (calls that outlive it end the attempt: new calls are
  served again and the next one waits the 5 minute cooldown, doubled for each failed drain in a
  row, up to 30 minutes); its saved slots are written as for any restart, the server restarts
  with the new `--n-gpu-layers` and the same other arguments, and the slots are restored.
  Callers wait during the drain and the restart (bounded by `max_wait_s`) rather than being
  refused. The fit is checked again just before the restart, with the free VRAM then: if the
  extra layers no longer fit (another model loaded, other programs took the memory) or a call
  waits to load a model, the upgrade is called off, the model keeps running as it is, and the
  attempt counts toward the cooldown. A start the server refuses (out of memory) goes back to
  the old layer count. The vision projector (`--mmproj`) counts in the model's memory need.
  At most one upgrade per model per 5 minutes; nothing is planned while a load or unload is in flight or
  a call waits for a model to load; layers are never moved off the GPU by it (eviction, the
  budget and the pool governor own that). Each upgrade is logged with the old and new layer
  counts and the reason (`vram_freed`), reported as a `promote` move, and `LoadedStatus` shows
  the new `gpu_layers`.
- **Every move says why.** The supervisor reports each move (`Supervisor::moves`) and the daemon
  sends it to every client as `model.residency` (`ModelResidency`: `action`, `model_id`,
  `holder`, `reason`, `ok`, `detail`, `seconds`, `bytes`). Reasons: `call`, `resume`, `room`,
  `more_gpu`, `swap_gain`, `gpu_rule`, `critic`, `aged`, `idle`, `config`, `grow`, `shrink`,
  `experts_to_ram`, `experts_to_gpu` (see [expert offload](#mixture-of-experts-expert-offload-implemented)), `promote`,
  `request`, `yield`, `stopped`, `budget`, `crashed`. A `pause` action can report a device-loss
  diagnostic that arrived after the server was retired. An eviction's `detail` names the model it made room
  for, a load's its placement. `model.swapped_out` keeps its coarser reasons (every eviction for
  a load is `room`).

**Review (before the controller).** Every path that moved local-model memory, who decided, and
on what signal:

| Path | Decided by | Signal | Reported |
| ---- | ---------- | ------ | -------- |
| Load for a call, and its evictions | supervisor (`plan` → arbiter) | a call for a model not loaded | `model.swapped_in/out`, every eviction as `room` |
| Idle unload | supervisor's own 15 s task | `idle_unload_s` | `idle` |
| Settings restart | supervisor's own task, spawned by a settings change or a load that raced one | `models.set_config`, rescan, CPU-lane pins | `config` |
| Pool growth | supervisor (`context.rs` via `Loaded::growth`), restarted by the same task | a call that does not fit, or a full pool | `grow` (missing from the protocol docs) |
| GPU-rule promotion | supervisor (`promotes`), same task | a call on a model running on the CPU while nothing generates | `promote` (missing from the protocol docs), a warning |
| Waiting agent's slot save and erase | supervisor, a task per waiting agent spawned from `acquire` | another agent took a slot on the model | a log line only |
| Stopped session's slots | engine (`hold_while_stopped` → `LocalModels::suspend`) | the user stops the session | a log line only |
| Resume restore and reload | engine (`ensure_resident`, a near-empty call) | steering, subagents done, Resume | indistinguishable from a call |
| `models.unload` | daemon RPC → supervisor | the user | `request` |
| Background calls giving way | supervisor, with the load view and `interactive_hold_min` core hands it | the quiet-machine rule | `local_model_waiting` only |
| Titles | core (`title_model`: only a model `Loaded` with a free slot) | first exchange | none |
| Prompt cache size | supervisor (`cache_room`) | each load | a log line |
| Saved-slot disk cache | `slot_files` (`swap_cache_mb`, oldest of the busiest session first) | each save | none |
| Budget | measured once at start | none | none |

Findings: decisions were split across the supervisor's two background tasks, its call path, the
engine and the RPC handler; nothing could see why a model moved beyond `room`/`idle`; slot saves
and restores, resumes and the budget were not reported at all; the budget never followed other
programs on the GPU; and `model.swapped_out`'s documented reasons left out `grow` and `promote`.
Races found: (1) a waiting agent's slot save runs in a detached task and can finish after the
agent resumed and took another slot, so its next call restores the older context (llama.cpp
then re-reads from where the prompts diverge: wasted work, not a wrong answer); (2) titles check
that a model is `Loaded` and then call it, so a swap-out in between makes the title call load
the model it meant not to; (3) there is no supervisor restart of a crashed `llama-server`: a
server that dies stays listed as loaded until it is unloaded, and its calls fail. The controller
removes the split and the missing reasons. The three races are fixed since: a call waits for its
own slot's save (race 1), titles use a call that never loads (race 2), and a crashed server is
unloaded as `crashed` and reloaded with a backoff (race 3), as described above. The desktop's
wait line words `local_model_waiting` and `model.residency` ([07](07-desktop-ui.md#waiting-status-line-implemented)),
and `imperium chat` prints each `model.residency` move as a dim line.

Not done yet: reading free VRAM through NVML instead of `nvidia-smi`;
saved-slot cache evictions and prompt-cache sizing as reported moves; noticing a crash between
calls sooner than the controller's 15 s look; and measuring all of it on a 16 GB GPU (swap and
restore times, the budget refresh beside another GPU process).

`models.config` returns, for every local model and every model-table row, what `models.toml`
saves (`saved`), what is in effect (`effective`, from the daemon's settings snapshot), the memory
plan and placement, and `reload_pending` when a loaded server was started with a different
shape. `models.set_config` replaces each named model's saved settings whole (all-null removes
them), refuses unknown ids, settings a vLLM model cannot use and invalid values with
`INVALID_PARAMS` (`local model <id>: <reason>` or `model table row <id>: <reason>`), and writes
nothing then; with `dry_run` it only returns the would-be result, which the desktop dialog uses for
live memory estimates. Saves are serialised, and so are the settings a rescan after a download
hands the supervisor, so a save is never undone by an older snapshot. A custom `llama-server` (`runtime.llamacpp.custom_path`)
must be llama.cpp b12180 or later: it needs `--kv-unified`, `--kv-unified-per-slot` and
`--no-cache-idle-slots`. This is not probed; an older binary exits at once, its log names the
unknown argument, and the usual quick-failure error surfaces that.

**Implemented (stage 2f): the CPU lane.** Some work needs accuracy, not speed: critiquing a plan,
reviewing a design, checking a proof. On a machine with plenty of system RAM, a larger model can
live entirely in RAM and run on the CPU beside the GPU models, at no API cost and with no
VRAM planned for it. A model-table row opts in with `placement = "cpu"`:

```toml
[[models.catalog]]
id = "critic"
spec = "llamacpp:Qwen3-30B-A3B-Q4_K_M"   # a llama.cpp model; other specs are refused
location = "local"                        # required for placement = "cpu"
tier = "strong"
tags = ["critique", "review"]
placement = "cpu"                         # auto (default) | cpu
# parallel = 1                            # slots; default 1 for a CPU-pinned row
# context = 32768                         # most tokens per agent; default runtime.llamacpp.context
# max_wait_s = 3600                       # longest a call waits for a slot or for room; default
#                                         # 3600, or runtime.llamacpp.max_wait_s if longer
```

- **Pinned, not planned.** A pinned model is served by its own `llama-server` started with
  `--n-gpu-layers 0 --device none`, even when VRAM is free. `-ngl 0` alone would still
  initialise the GPU backend (compute buffers in VRAM) and run large batched operations there;
  `--device none` (llama.cpp b12180, `common/arg.cpp`) gives the server no GPU device at all.
  A model with an `mmproj` projector also gets `--no-mmproj-offload`, so the projector stays
  off the GPU without relying on it following `--device`. What is guaranteed is exactly that:
  Imperium plans zero VRAM for the model, passes those flags, and never counts it against the
  VRAM budget. The planner places it with
  `place_on_cpu`: weights, the KV pool (as it starts or has grown, unless the model's settings
  fix it), and the runtime overhead all count against RAM, so loading it leaves the GPU models' placements as they were. Nothing here has
  been measured on hardware (a driver may still hold a little memory for the process). The
  existing "partial" placement is different: it splits a model that does not fit the GPU, and
  still prefers the GPU. `placement = "cpu"` is validated at startup: it needs
  `location = "local"` and a `llamacpp:<id>` spec (a cloud row, another endpoint, or a vLLM
  folder is refused with the row's id); `parallel`, `context`, and `max_wait_s` are now per-model
  settings (`slots`, `context`, `max_wait_s` under `[runtime.llamacpp.models."<id>"]`), still
  accepted on the row, only valid with `placement = "cpu"` there, and at least 1 (a row and a
  model table that set the same key to different values are refused, naming both); and rows naming the same model must agree on `placement` and
  on those three, because the model is served once.
- **One RAM budget.** Everything that lives in RAM is counted together against free RAM less
  `runtime.llamacpp.ram_headroom_mb`: the CPU lane's weights and KV, every server's
  `--cache-ram` (the lane's included, sized from what is left after its weights as for any
  model), and any GPU model's layers that spill into RAM. Saved slots (stage 2d) live on disk
  and are not RAM. A pinned row that does not fit the RAM budget is refused at load with the
  usual "not enough memory" error and reported unavailable to routing, which falls to the next
  choice; it never spills onto the GPU. `models.local` lists it with `placement` `cpu`,
  `cpu_lane: true`, and its own slot count.
- **Outside GPU swaps.** Evicting a pinned model frees RAM and no VRAM, so it is never chosen
  as the victim of a swap made for GPU memory, however long it has been idle. The arbiter puts
  it last among candidates: it is evicted only when a newcomer cannot be placed unless the RAM
  it holds is freed, and then by the usual rules (nothing in use is evicted; one an agent is
  mid-turn on is waited for). It unloads after `idle_unload_s` like any model. Known cost: a
  newcomer that needs only RAM (a CPU-lane model, or a GPU model's RAM share) evicts idle GPU
  models before the lane, even when freeing the lane alone would have been enough; the order is
  kept simple on purpose, and the evicted models come back by the usual swap.
- **Measured speed.** After each model call the agent loop reports the tokens generated and how
  long generating them took, from the first generated token to the end. A thinking model's
  reasoning (`reasoning_content`, or `reasoning` from some services) counts as generated: it
  is in `completion_tokens` and starts the window, though it is not shown as reply text, and it
  sets the event's time to first token. A call whose window is under 100 ms (a buffered
  response or a reply of a few tokens) or that streamed nothing (a tool call alone) is not
  counted, since its time is mostly reading the prompt; its event's `tokens_per_sec` still
  shows tokens over the whole call. The supervisor keeps a running tokens-per-second per model,
  weighted by tokens so a short reply does not outweigh a long one, and `models.local` lists it
  as `tokens_per_s` (`imperium models local` and the desktop panel show it). It is kept after
  the model unloads and reset when the daemon restarts. `llama-server`'s own `timings` object
  is not read; the call's measured time is used.
- **Not in the ranking.** A CPU-pinned row is left out of the ranking by tier, so a task asking
  for `strong` work never lands on the slow lane by accident. It is chosen when an agent names
  it, or when a routing rule lists it in `use`. A rule matches one tag, so send each tag of
  the work you want on the lane to the row:

  ```toml
  [[routing.rules]]
  when_tag = "critique"
  use = ["critic"]

  [[routing.rules]]
  when_tag = "review"
  use = ["critic"]

  [[routing.rules]]
  when_tag = "verify"
  use = ["critic"]

  [[routing.rules]]
  when_tag = "proof-check"
  use = ["critic"]
  ```

  If the lane is unavailable (RAM short), the rule falls through to the ranking and, failing
  that, the session's model.

The four rules above are now built in, as [routing extras](#routing-extras-implemented): write
your own only to change where those tags go. Not done: giving CPU tasks a longer
`max_wall_s` and never sending a task with a short deadline to the lane. There is no task
deadline in the task contract on this branch; `LocalModels::tokens_per_s` is the measurement
that scheduling will use. The lane serves one call at a time unless `parallel` is raised, so
CPU tasks queue behind each other; the row's `max_wait_s` (default an hour, or the global
`runtime.llamacpp.max_wait_s` if longer) bounds that wait, so a call queued behind a
multi-minute task does not fail at the global 600 s.

*Choosing a model for the lane.* Prefer a mixture-of-experts model with few active parameters
over a dense one of the same quality: it reads only the active experts per token, which is what
limits generation on a CPU. A Qwen3-30B-A3B-class model (Apache-2.0; about 3B active
parameters of 30B) at `Q4_K_M` is the suggestion. These are estimates, to be replaced by a
measurement on the development machine before this becomes a default: about 18 GB of weights
plus a few GB of KV cache at 8-32K context, so a 64 GB machine holds it beside a 16 GB GPU's
models with room for the OS; tens of tokens per second on a desktop CPU, against about 4 for a
dense 32B model. A prompt of tens of thousands of tokens still takes minutes to read on the
CPU, which suits critiques that can wait. Use only models whose licence you have checked
(Apache-2.0 and MIT are the ones Imperium will suggest).

**Implemented (phase 7):** Hugging Face model folders (a `config.json` with safetensors files)
in `models.folders` are discovered as `vllm:<folder name>`, their shape read from `config.json`
(including `text_config` for multimodal models). They are planned GPU-only (vLLM does not
offload to system memory) and served by a supervised `vllm serve <folder>
--served-model-name <id>` on a free loopback port, with `--max-model-len` (the per-session
context), `--max-num-seqs` (the slots; no token pool), and a `--gpu-memory-utilization` sized to the model's
share of free VRAM plus 5%, capped by `runtime.vllm.max_gpu_memory_utilization`. vLLM is
available on Linux (including inside WSL2) through `runtime.vllm.command` (default `vllm` on
`PATH`), and on native Windows through a WSL2 distribution ([WSL mode](#vllm-in-wsl2-windows-implemented));
elsewhere such models are listed but unavailable, so routing falls back. The managed `uv`
environment and the Docker image are described below; on macOS, run Imperium on a Linux host
and use it through [SSH](05-tools-and-isolation.md#ssh-hosts).

The supervisor does not know either runtime by name: it holds an ordered list of runtime
backends (`RuntimeBackend` in `imperium-local`), llama.cpp then vLLM by default, and serves a
model with the first available one that accepts its format. A backend decides where a model
fits (GPU and RAM, or GPU only), the server's arguments, and checks its executable, which the
process launcher looks up by the backend's id. Adding a runtime means implementing the trait
and passing it to `Supervisor::with_backends`.

- **llama.cpp:** llama.cpp's own release builds per backend (CPU, CUDA 12/13, Vulkan, ROCm,
  Metal) are downloaded on demand and verified by SHA-256 ([runtimes](#runtimes)). Users can
  point at their own `llama-server` build instead, and one already on the machine is used
  while none is installed.
- **vLLM** (managed environment, implemented): installed into a managed `uv` environment on
  Linux/WSL2 (or, from native Windows, inside a WSL2 distribution: [WSL mode](#vllm-in-wsl2-windows-implemented)),
  or run from the official Docker image, or used on a remote host. Imperium never
  bundles vLLM and never sets it up by itself: only `imperium runtime vllm setup` does, after
  showing what it needs and asking.
  - `imperium runtime vllm setup [--docker | --wsl] [--yes] [--version <v>]` prints the requirements,
    the GPUs found and the folder, then asks (without a terminal `--yes` is the only way to
    approve). A virtual environment mode needs `uv` on PATH and about 10 to 15 GiB of disk
    (PyTorch, CUDA libraries, vLLM), Linux or WSL2, and an NVIDIA GPU with a CUDA 12 driver
    (the PyPI build targets CUDA); it runs `uv venv --python 3.12` and `uv pip install
    vllm==<version>` under `<data dir>/runtimes/vllm/<version>/venv`, then `vllm --version`. Docker
    mode (`--docker`) needs Docker and, for NVIDIA GPUs, the NVIDIA Container Toolkit, runs `docker
    pull <image>` (about 10 to 20 GiB), and starts each model in a container of its own:
    `docker run --rm --pull=never --security-opt no-new-privileges --gpus all --ipc=host`, the
    model folder mounted read-only, the port published on the loopback only, `--entrypoint vllm`.
    `--pull=never` means only the image setup pulled is used; a start that finds it missing says
    to run `imperium runtime vllm setup --docker`. `--gpus all` and `--ipc=host` are what
    vLLM's own instructions use: the container sees every GPU (not only the one the planner
    chose) and the host's shared memory, and runs as the image's user (usually root) inside its
    container; `--cap-drop=ALL` is not used because it is not known to work with the NVIDIA
    runtime and vLLM. For AMD or Intel GPUs set `runtime.vllm.docker_image` to a build for them.
    The container's name holds the daemon's pid, a counter and the port. It is removed when the
    model stops, when a start fails or is cancelled, and when the daemon drops the server. Each
    container carries two labels, `imperium.scope=<host name>:<hash of the data folder>` and
    `imperium.pid=<daemon pid>`. A container a killed daemon left behind is removed by a sweep that
    runs once when the first daemon of the process starts, in the background: it lists only
    containers with this host's and data folder's scope label and name prefix, and removes those
    whose pid no longer runs (never this daemon's own). It assumes Docker and the daemon share a
    host and a pid namespace, so with `DOCKER_HOST` set (a remote or differently namespaced
    Docker) it does nothing, and each of its Docker calls is killed after 10 s. The server's pid in the resource monitor is the `docker run` client's,
    so its CPU, RAM and GPU figures are the client's, not the container's.
  - The version and image are pinned in `runtimes/vllm.env` and overridden by
    `runtime.vllm.version` and `runtime.vllm.docker_image` (or `--version`); both are checked
    against the characters a version or image reference uses before they reach a command.
    Everything runs without a shell; output is shown line by line with URL credentials and
    Hugging Face tokens masked, and no secret is put on a command line or in the record
    (`managed.json`, written last, so an interrupted setup records nothing; a record naming a
    version or image setup could not have written is ignored and refused by `remove`). `uv`
    and `docker` inherit the caller's environment, so `UV_*`, `PIP_*` and proxy variables apply
    (setup lists the names of those set, never their values), and `uv` may download a Python of
    its own. vLLM is started with `VLLM_NO_USAGE_STATS=1` and `DO_NOT_TRACK=1`. A command
    that runs over an hour is killed. A failure removes the unfinished environment and shows the
    end of the failing command's output; setting up what is already recorded changes nothing,
    and another version, mode or image needs `remove` first. `--version` applies to the virtual
    environment only; with `--docker` the image names the release.
  - `imperium runtime vllm status` shows the mode (and distro), version, folder and size and which `vllm` the
    daemon starts; `imperium runtime vllm remove` deletes the version's folder (and nothing else)
    or runs `docker rmi`, after asking, and warns when the daemon is running (models loaded
    from the environment fail once it is gone). An agent's shell command `imperium runtime vllm
    setup|remove` is left to a person to approve, as the other commands that install or remove
    software are.
  - The daemon uses it when it starts: a `runtime.vllm.command` that is set wins, `vllm`
    included (which forces the one on PATH); else the managed environment's `vllm` (venv or
    WSL) or its container (Docker); else `vllm` on PATH. On Windows only a WSL environment (or
    a command pointing into WSL) is usable. Restart the daemon after setup or removal.
  - Tested with a fake command runner (no `uv`, `pip`, Docker or vLLM runs in tests); not yet
    verified on hardware, so the first real setup, the container arguments and the free-space
    check (none: the requirements are shown, the disk is not measured) are the things to watch.
  - The daemon offers the same to the desktop app (**Models -> Local models**): `runtime.vllm_status`
    (what is installed, which modes this machine allows and why not, whether a restart is needed,
    the running job), `runtime.vllm_setup` and `runtime.vllm_remove`. The last two are the
    user's own calls. Setup without `approved` returns the plan lines and their hash and installs
    nothing (WSL mode lists the distributions); an approval must name that hash, so a changed
    version, image, mode, distribution or line runs nothing. It is refused while local models are
    off, for Docker on a server, venv mode outside Linux and WSL mode outside Windows. One setup
    or removal runs at a time, on a blocking thread, and reports `runtime.vllm_progress` (`done`, or
    `failed` with the step and its last lines, masked). Removal without `approved` only says what
    would go. A running setup cannot be cancelled, and `restart_needed` covers only what the daemon
    itself changed, not a change made with the CLI.
- Each loaded model is a supervised process with a port, health check, idle timeout, and
  memory reservation. Multiple slots (`--parallel`) over one KV pool (`--kv-unified`) let one
  loaded model serve several agents concurrently; an agent holds a slot and a token reservation
  only while a model call runs.

#### Idle unload

A model is unloaded once idle for `idle_unload_s` (default 60) when no live session uses it, that
is, every session whose agents ran on it has been deleted or archived, or has moved its agents to
another model. While an open session uses it, it stays for at least 15 minutes. Unloading releases
its Hardware-Lock holder record. A call for a model that does not fit evicts an idle model without
waiting for either timeout.

A model that is unloaded or has its pool shrunk is remembered with the pool it needed, for an hour
from when the pool was given up or a call last needed it: the next call that loads it starts it at
that size, and a pool shrunk while the model stays loaded grows straight back to it. A model is not
restarted to move it to the GPU within a minute of being loaded.

#### vLLM in WSL2 (Windows, implemented)

On native Windows the daemon runs vLLM inside a WSL2 distribution; Imperium itself stays a
Windows program. `imperium runtime vllm setup --wsl` makes the same managed `uv` environment
inside the distro, and the daemon then serves `vllm:<folder>` models by starting `vllm serve`
there, so routing, memory planning and the resource monitor treat them like any other local
model. Without that setup (or a `runtime.vllm.command` pointing into WSL) vLLM models stay
listed but unavailable, as before; the `problem` text says to run the command.

- **Which distro.** `runtime.vllm.wsl_distro`, else WSL's default distro, read from
  `wsl.exe -l -v` (its UTF-16 output is decoded, with or without a byte order mark, and a
  localised listing parses the same). It must run under WSL2 (WSL 1 has no GPU), and Docker
  Desktop's internal `docker-desktop` distros are refused.
- **Setup** runs, each as `wsl.exe -d <distro> --exec <program> ...` (no shell inside WSL, and
  no `~`, so the home folder comes from `printenv HOME`), in this order: the distro answers;
  `uv --version` (also tried at `~/.local/bin/uv` and `~/.cargo/bin/uv`, because `--exec`
  does not read a login shell's PATH; if none runs, setup says how to install `uv` inside the
  distro and stops: Imperium never installs it); `nvidia-smi -L` (also at
  `/usr/lib/wsl/lib/nvidia-smi`), which confirms a CUDA driver is visible in WSL and otherwise
  stops with an explanation (the NVIDIA driver for Windows provides it; no Linux driver goes
  into WSL); `rm -rf` of any leftover environment of an earlier failed run; `uv venv --python 3.12`;
  `uv pip install --python <venv>/bin/python vllm==<version>`; `<venv>/bin/vllm --version`; and
  last, the record. A failure removes the unfinished environment inside the distro and records
  nothing. Setting up what is already recorded checks that its `vllm` is there and changes
  nothing; another distro or version needs `remove` first. The same rules as the other modes
  apply: it asks first, output is masked, a command that runs over an hour is killed, and the
  commands run through the same fake-able runner in tests.
- **Where it lives.** `~/.local/share/imperium/runtimes/vllm/<version>/venv` in the distro's own
  Linux filesystem (fast, and a Windows-side environment could not run there). `managed.json`
  on the Windows side records `mode: "wsl"`, the distro and that Linux path; a record whose
  distro or path setup could not have written is ignored and refused by `remove`, which then
  runs nothing. `status` asks the distro whether the `vllm` is there (which starts the distro if
  it is stopped); `remove` runs `rm -rf` on the version's folder inside the distro (a distro that
  is gone is a warning, and the record is dropped), after asking.
- **Launch.** `wsl.exe -d <distro> --exec env VLLM_NO_USAGE_STATS=1 DO_NOT_TRACK=1
  VLLM_HOST_IP=127.0.0.1 <venv>/bin/vllm serve <model folder> <extras> --host 127.0.0.1
  --port <port>`: an argument list, no shell, the folder passed as an argument and not
  mounted. `env` only sets the no-telemetry variables and `VLLM_HOST_IP`, which a Windows
  environment variable would not reach inside WSL; a program path containing `=` is refused,
  since `env` would read it as an assignment. The daemon supervises `wsl.exe`.
- **Model folders** are translated by a pure function: `C:\Models\x` becomes `/mnt/c/Models/x`
  (WSL's default automount root; spaces are fine, being one argument), and
  `\\wsl$\<distro>\...` or `\\wsl.localhost\<distro>\...` becomes the path inside the distro
  (refused when it names another distro). Other UNC paths, paths relative to a drive or to the
  current drive, and `..` are refused with a message, and the start fails before anything runs.
  Only drives the distro auto-mounts under `/mnt/<letter>` are reachable: `subst` drives,
  mapped network drives and a custom `automount.root` in `wsl.conf` are not. Reading a model
  from `/mnt/c` is slow (a 9P file system); a copy inside the distro loads faster (add its
  `\\wsl$\<distro>\...` folder to `models.folders`).
- **Networking.** vLLM binds `127.0.0.1` inside WSL2, whatever `runtime.vllm.extra_args` say
  (every `--host` argument, abbreviations such as `--hos` included, is dropped and
  `--host 127.0.0.1` is appended last), and the daemon connects to the same port on Windows
  through WSL2's localhost forwarding. The HTTP server is never bound to `0.0.0.0`; `env` also
  sets `VLLM_HOST_IP=127.0.0.1`, so vLLM's internal distributed endpoints do not pick the
  distro's network address either. Before a start, `%USERPROFILE%\.wslconfig`
  is read: `localhostForwarding=false` (or a `networkingMode` of `bridged`, `virtioproxy` or
  `none`) without mirrored networking makes the start fail at once, naming the setting. If the
  model does not become ready in time, the message points at forwarding too.
- **Lifetime.** `wsl.exe` is only a relay, and killing it does not reliably end the `vllm`
  behind it, so stopping a model (and a failed or cancelled start, and dropping the server)
  signals the process inside the distro: `pkill -TERM -f` of its own command line (the `vllm`
  path, `serve`, the translated model folder and the port, so another model is never matched
  even on the same port), then `pgrep -f`
  for up to 10 s, then `pkill -KILL -f` if it is still there. A daemon that is killed outright
  leaves the `vllm` running in the distro; `wsl.exe --exec pkill -f vllm` (or `wsl --shutdown`)
  ends it. The server's pid in the resource monitor is `wsl.exe`'s, so its CPU, RAM and GPU
  figures are the relay's, not vLLM's.
- **Command pointing into WSL.** `runtime.vllm.command` set to `/path/to/vllm` or
  `\\wsl$\<distro>\path\to\vllm` is used the same way (a plain `/path` takes the distro from
  `runtime.vllm.wsl_distro`, else the default); any other command is a Windows executable, which
  cannot run vLLM, and the models stay unavailable.
- Docker mode, the native Linux path, and `--version` are unchanged. Tested with a fake command
  runner and a fake `wsl.exe` script (unix-only tests; no WSL, `uv`, vLLM or GPU runs in
  tests); **not yet verified on hardware**: the first real setup, localhost forwarding, GPU
  visibility in the distro, and how `pkill` sees vLLM's engine processes are the things to
  watch.

#### Cursus models: cursus-server (implemented, stage 1)

Imperium serves the local Princeps models with `cursus-server`, from
the Imperium-Models repository (`models/cursus`). Each
model is one looped-decoder `.safetensors` file with `tokenizer.json` beside it. Ratio profiles
use the same adapter.

- **Served model files.** A `.safetensors` file outside a Hugging Face folder is read for its
  header: the 8-byte length, then at most 1 MiB of JSON. It is a Cursus model only when
  `__metadata__.cursus_format` is `cursus-loop-v1`, never by its name; it is listed as
  `cursus:<file stem>` with format `CursusSafetensors`. `cursus_config` (the model's loop
  configuration as JSON, at most 64 KiB) gives the shape, every number checked against a range and
  no unknown field accepted. A marked file whose header names another format, has no
  `cursus_config` or an out-of-range number, or describes more weights than the file holds is listed
  with a `problem` and never loaded; so is one without `tokenizer.json` beside it. A header that is
  too large, runs past the file or is not JSON leaves the file unlisted. Older weight files that
  lack these keys are not listed. Hugging Face folders stay vLLM's and GGUF files llama.cpp's.
- **The server.** There are no release builds yet, so Imperium uses a build the user supplies. In
  a checkout of Imperium-Models, in `models/cursus`, run
  `cargo build --release -p cursus-server` and add `--features cuda` for an NVIDIA GPU build.
  Approve the executable with `imperium runtime cursus use <path>`, at a terminal only: there is no `--yes`, and the command
  refuses to run without an interactive terminal, so a script, a pipe or an agent cannot approve
  a binary. It shows the file's path, size and SHA-256 without running it, and refuses a
  relative path, a symbolic link, a non-file, or a file inside the session workspaces, the
  worktree folder or a temporary folder (`%TEMP%`, `%LOCALAPPDATA%\Temp`, `/tmp`, `/var/tmp`,
  `/dev/shm`). Once the user
  confirms, the file is copied to `<data>/runtimes/cursus-server/user/<sha256>/` (kept when a copy
  with that hash is already there, as when the build a running server uses is approved again),
  and only then is the copy asked for its `--version`, from its own folder and with the server's
  environment allowlist. Whether the build has CUDA comes from that output when it says, else
  the user is asked (before anything is recorded); it is recorded with the hash in `<data>/runtimes/cursus-server/user.json` (and
  `runtime.cursus.custom_path` is set). Nothing is searched for on `PATH` and nothing is
  downloaded. Without an approval a `cursus:` model's `problem` and a failed load say how to build
  and approve one. Approving a different build removes the copy folders of earlier approvals that nothing holds
  (best effort: on Windows a folder a running server holds cannot be deleted and stays; on Linux
  a process running from it or with it as its working directory keeps it; on macOS none is
  removed). `imperium runtime cursus status` shows the approved build.
- **A released build.** `imperium runtime cursus install` (and `update`, `remove`) work at a
  terminal only, with no `--yes`. Imperium ships a pin (`cursus_pin.json`: the repository, the
  release, each archive's SHA-256 and the releases withdrawn since). It pins no release yet, so
  `install` refuses and nothing is fetched. An archive is used only when it hashes to the pin and
  to the digest GitHub publishes, and it is unpacked by the llama.cpp installer's extractor. Every
  file of the build is recorded with its hash; each launch opens them all through handles held
  while the server runs and refuses a changed, missing or extra file, and a withdrawn release.
  Nothing updates by itself: with `runtime.cursus.update = "ask"` `status` names a newer pinned
  release. A build approved with `use` comes before an installed one. `scripts/cursus-pin.mjs`
  writes a pin from archives and their attestations, and fails on a missing attestation or
  another signer.
- **The deployment package.** `house_models.json` holds the one approved package served as
  `princeps`: its files with their addresses and SHA-256, the `cursus-server` release, the context
  and the memory it needs. It holds none yet. `models.house` offers a package only when every
  file has a source; `models.install_house` (the user's own call, like `models.download`)
  downloads it into `<download folder>/house/princeps/`, deleting a file that does not hash.
  A file in that folder loads only when every file still matches, on the
  named release and within its context. Knowledge agents prefer a `princeps` row, then Emperor,
  unless `routing.knowledge_model` or a rule says otherwise. A model of the user's own that is
  called `princeps` loads as any of their models does.
- **Sizes.** The file may list several packages served as `princeps`. The one offered is the
  installed one, else the largest whose memory, release and context needs this computer meets,
  else the smallest with what is missing. A download that broke off is continued from its `.part`
  file, and a load is checked against the package the file belongs to.
- **Trust anchor.** The design rests on the data folder, and its protection is in place
  (#304, #330): `<data>/runtimes/` (`cursus-server/user.json` and the copies included) is refused to
  agent file tools in every mode, and a command line naming it asks every time in modes that
  permit execution. `imperium runtime cursus use` also asks every time in those modes, and the
  CLI refuses approval from a process an agent started. Plan mode refuses execution. Agent
  commands to set or unset `runtime.cursus.*` are refused in every mode. On a desktop daemon,
  the `config.set` RPC requires the user's own local connection for these keys, including
  when the value is null to unset a key. These are **guards, not boundaries**
  ([05](05-tools-and-isolation.md)). The recorded residuals: another process of the same user
  running outside Imperium's tools can write the data folder, and with it `user.json` and a
  matching copy; the command-line floor reads text, so an interpreter or script that builds the
  path, or a `$VAR` path, is not seen; the caller checks decide from process ancestry, which a
  process detached from the agent's tree can escape; and on macOS the check-to-exec gap below
  remains. The hash and folder checks defend against accidents, stale copies and a swapped
  file, not against a same-user process that can also rewrite the record. The only boundary is
  the OS or container isolation tier.
- **Launch.** Imperium verifies the approved copy before each launch. Its directory must
  contain only the executable. The launcher re-hashes the file off the async worker
  threads and keeps the verification handle open for the life of the server. On Linux it
  launches through `/proc/<daemon-pid>/fd/N`, so the same file the daemon hashed is
  executed even when a resource-cap launcher starts it. On Windows the handle denies
  writes and deletes while open. On macOS the launcher runs the copy by path, leaving
  a short gap between verification and execution. The working directory is the copy's
  directory. Shared-library lookup follows the platform loader and the allowed environment.
  The adapter passes `--model <file> --tokenizer <dir>/tokenizer.json --host 127.0.0.1
  --ctx-size <pool-tokens> --parallel 1 --device <cpu|cuda> --alias <id>`.
  It appends `runtime.cursus.extra_args` followed by any per-model extra arguments, then the
  launcher appends the chosen port. Settings validation rejects `--host` and `--port`
  in `runtime.cursus.extra_args`, including abbreviations and `=` forms. The adapter also
  strips those options from the combined extra arguments. The child inherits only
  `PATH`, `TEMP`, `TMP`, `HOME`, `LANG`, `CUDA_PATH` and `CUDA_VISIBLE_DEVICES`, plus
  `SYSTEMROOT`, `WINDIR` and `USERPROFILE` on Windows and `TMPDIR`, `LD_LIBRARY_PATH`,
  `CUDA_HOME` and `CUDA_ROOT` on Unix. A successful `/health` response marks the server ready.
  The log is `<data>/logs/cursus-<id>.log`.
- **A server that stops serving.** Imperium polls `/health` every 2 s after startup, with a
  2 s timeout. A 503 or three consecutive timeouts while the server still accepts connections
  counts as a crash. The supervisor stops the process, records the unload with reason
  `crashed` and can load the model again on a later call. An HTTP response resets the
  timeout count. The process check handles refused connections.
- **Memory and slots.** The adapter places the model entirely on one device.
  `runtime.cursus.device = "auto"` uses the GPU if the approved build was recorded with CUDA
  and the model fits. Otherwise it uses the CPU. Set `runtime.cursus.device = "cpu"` to
  require CPU execution or `"cuda"` to require the GPU. A CUDA launch with a build
  approved as CPU-only is refused. The catalog CPU lane (`placement = "cpu"`) applies
  to local `llamacpp:` rows. The planner budgets the larger of the file size and four bytes
  for each parameter the header describes, plus an f32 cache estimate and runtime overhead.
  Imperium plans one slot and passes the effective token pool as `--ctx-size`.
  `runtime.cursus.context` defaults to 32768. Sizing accounts for per-model settings, the
  model's context limit and how much fits in memory. Calls waiting for the slot queue in
  Imperium, regardless of profile. Every lease carries a `max_tokens` cap.
- **Requests.** The agent chat client omits `tool_choice`, `stop` and `response_format`
  from its chat requests. The OpenAI-compatible relay drops null fields and removes
  `tool_choice` when `tools` is explicitly an empty array. After this filtering, the
  Cursus adapter preserves `none` and `auto` for `tool_choice`, maps other remaining choices
  to `auto`, and drops `stop` and `response_format`. The chat client reads streamed
  `reasoning_content` as reasoning when the server returns it. These are adapter rules.
  The options supported by a particular server build depend on its version.
- **Validation.** The [Cursus CPU fixture](11-ci-cd.md#cursus-cpu-fixture) is designed to exercise
  the approved launch path, loopback health and one fixed chat response on Windows and Linux.
  A live run with a real `cursus-server` build and model is a separate validation step.
  Managed runtime downloads, release verification and CUDA detection via `/props`
  remain follow-up work.

## Hardware awareness

**Implemented (phase 4):** at start the daemon probes system memory and cores (`sysinfo`) and
GPUs: NVIDIA through `nvidia-smi`; on Linux AMD through `rocm-smi --json`, else the kernel's
`sysfs` (`amdgpu`'s `mem_info_vram_*`), and Intel through `xpu-smi` (JSON), else `sysfs` (`lmem_*`
of a card with local memory, so an integrated GPU, which has none of its own, is not listed);
Apple Silicon through `sysctl` (the chip's name and `hw.memsize`: the GPU shares the machine's
memory, so models are planned against RAM and the GPU is listed, labelled *unified memory*, but
adds no VRAM to the budget). Each tool is spawned without a shell and killed after 10 s. A tool
that is not installed is remembered for the life of the daemon; one that fails is given up on
after three failures in a row, so a broken driver cannot slow every refresh. Every figure is
range-checked, and a GPU whose memory in use is not reported counts as half free for planning
(neither all of it nor none). The AMD and Intel formats were written from the vendors'
documentation and are tested on synthetic samples laid out as the vendors document them
(`tests/fixtures/gpu`: `rocm-smi`, `xpu-smi`, DRM `fdinfo`, the Windows adapter and counter
output), not yet verified on hardware.
On Windows, AMD and Intel GPUs come from PowerShell (run from the system folder, without
`unsafe`, which reading DXGI would need): `Get-CimInstance Win32_VideoController` and the display
class registry key's `HardwareInformation.qwMemorySize` for the real size (`AdapterRAM`
saturates below 4 GiB), once per daemon, and the language-independent
`Win32_PerfFormattedData_GPUPerformanceCounters_*` WMI classes for memory in use and load. Cost: a machine
with no AMD or Intel PCI display adapter (NVIDIA-only, say) spawns PowerShell once and never
again for the GPU list; on such a machine the counters run (at most every 5 s) only while the
resource monitor or a benchmark is active and wants a process's GPU memory. With an AMD or Intel
adapter they also run when the GPU list is read (the 30 s budget refresh). The WMI class and
property names the counters come from are not yet verified on hardware; when both memory lists, or
the engine list, come back empty the script falls back to `Get-Counter` (English counter names), and an empty result on a real
machine with a GPU means the names need correcting. A run that
fails or prints something unreadable is retried after 30 s, doubling up to 15 min. Accuracy
limits: the counters are named by adapter LUID, so the memory in use is filled in only when the
machine has a single PCI display adapter and it is not above the adapter's size, and otherwise
stays unknown (half free for planning); utilisation is the busiest engine's (an engine's being the
sum over its processes, at most 100) and is shown only with a single PCI display adapter and a
single adapter LUID in the counters (the Microsoft Basic Render Driver's aside), else unknown, never zero; temperature is not available for AMD
and Intel on Windows, since Windows exposes it only through vendor libraries, which need `unsafe`
code (forbidden in this workspace); only discrete
Intel GPUs (Arc A/B/C/S series, Flex, Data Center) are listed, not the integrated "Arc Graphics" or
Arc `140V` of Core Ultra processors, as on Linux; the output is decoded lossily, so a non-ASCII
adapter name may be garbled. Because the budget follows the machine's free memory and counts
what the loaded models hold, a total above the planned GPUs' size (possible when the memory in
use is unknown) is cut to that size. A runtime build drives one vendor's GPUs, so the budget counts NVIDIA's when there
are any, else the first AMD or Intel GPU's vendor, and only a GPU with at least 4 GiB (an
integrated GPU's carve-out is not worth offloading to); the others are shown in the monitor, not
planned on, and with no usable GPU models run on the CPU. Because the GPU names are part of the
[benchmark fingerprint](#local-model-benchmark-implemented), results recorded before an AMD,
Intel or Apple GPU was listed no longer match this machine once.
`[hardware] vram_mb` and `ram_mb` override the probe for GPUs it cannot read, or to plan as if
memory were smaller.
The budget is the free VRAM and the available RAM less `runtime.llamacpp.ram_headroom_mb`,
measured at start and again every 30 s by the [residency
controller](#residency-controller-implemented) (VRAM always, RAM while no model is loaded);
loaded models reserve what the planner estimated. The runtime overhead beside the weights and
the KV cache grows with the context: 256 MiB, the logits of one 512-token step
(`512 × vocabulary × 4` bytes) and buffers of `context × embedding width × 8` bytes, from the
GGUF header, never below 512 MiB (and 512 MiB when the header gives neither the width nor the
vocabulary). It is [calibrated](#memory-estimate-calibration-implemented) per model and split. `backend = "auto"` picks `cuda13` for an NVIDIA driver of the
580 series or newer, `cuda12` for older drivers, `vulkan` for an AMD or Intel GPU, `metal` on
Apple Silicon, and `cpu` otherwise; set `rocm` explicitly.

### Mixture-of-experts expert offload (implemented)

A mixture-of-experts model's layers hold expert tensors (`blk.<n>.ffn_*_exps`) that a token
mostly does not use, so keeping some of them in system RAM (llama.cpp's `--n-cpu-moe N`, the
first `N` layers' experts) costs far less speed than moving whole layers off the GPU. The
scheduler decides it as part of its plan:

- **Sizes.** The scanner reads each GGUF's tensor table after its metadata and sums the expert
  tensors per layer (from their shapes and ggml types); a Hub header is read the same way through
  the `Range` reader, within its 64 MiB cap, and a Hub variant's experts are taken as the share
  of its size that one header showed. A dense model has none and is planned as before.
- **The split order.** The planner places a model with every layer on the GPU when it fits
  (weights, the KV pool of `kv_bytes_per_token × pool_tokens`, the overhead); else with the
  experts of the fewest first layers in RAM that let the rest fit, as long as RAM holds them;
  else with the existing partial `--n-gpu-layers` split. Context ceilings and pool growth use
  the same planner, so a pool may grow past what fits the GPU whole by moving experts.
- **Moves.** When a call needs a larger pool and the restart keeps more layers' experts in RAM,
  the move is reported as `experts_to_ram`; when the pool governor shrinks a pool and experts
  come back, `experts_to_gpu`. Both follow the rules of `grow` and `shrink`: never a model in
  use, swap limits and `swap_gain` as before. The arbiter counts every layer on the GPU with
  experts in RAM as the cheaper move: no other model is swapped out only to bring the experts
  back. The budget refresh changes what later starts plan against; a loaded model is not
  restarted for it alone.
- **Calibration.** A model measured while running with experts in RAM is recorded in its own
  lane (`gpu_experts`), against the part of the weights planned on the GPU, and that correction
  is applied while it runs with that split.
- **Setting.** `cpu_moe_layers` per model (`[runtime.llamacpp.models."<id>"]`, and
  `LocalLaunchSettings.cpu_moe_layers` in `models.set_config`): `"auto"` (the default, the
  above), `"off"`, or a fixed number. A `--n-cpu-moe N` (or `-ncmoe N`) in the model's
  `extra_args` wins over it as a fixed `N`, and `--cpu-moe` (or `-cmoe`) as every layer: the
  planner, the reported placement and calibration use that count, and the scheduler never moves
  it. `models.local` rows and `models.config` report the planned split
  (`cpu_moe_layers`) and the expert sizes (`expert_bytes`, `expert_layers`, and on rows
  `expert_first_layer`); `models.hf_files` and `models.recommend` give the fit
  `gpu_experts_in_ram` with `cpu_moe_layers` when the model fits only that way, ranked between
  `gpu` and `partial`.
- **Setting `moe_context_policy`.** Per model, beside `cpu_moe_layers` (`"context"`, the default, `"speed"` or `"balanced"`; `LocalLaunchSettings.moe_context_policy` in `models.set_config`, reported in effect by `models.config`): what gives way when the KV pool and the experts compete for VRAM; see "Mixture-of-experts: experts first, then context" above.

### Memory estimate calibration (implemented)

The planner's estimate is static, and real servers differ from it (compute buffers, driver
reservations, the pack's own allocations). A benchmark run
([peak memory](#local-model-benchmark-implemented)) reads the model's server from before it loads until its
prompts end; the highest reading is compared with what the static estimate gave the model.
The ratio is kept per model and lane in `<data>/calibration/<fingerprint>.json`, one file per
hardware fingerprint (the benchmark's: machine, GPUs and runtime pack), so a new GPU or pack
starts from the static estimate. What is compared is the model's fixed memory as the static
estimate has it (weights plus the 512 MiB overhead) against the peak less the static KV cache of
the pool it ran with, never against the already-corrected plan, so repeated runs converge on the
true ratio instead of compounding. A later run is averaged with the earlier ones, except that a
higher ratio counts in full: a quiet run does not lower what a busy one showed.

A reading is used only when a benchmark run answered all its prompts, from the server process
that loaded the model (a restart resets the peak), for a llama.cpp model without a draft that is
wholly on the GPU, wholly in RAM, or in unified memory. Split placements and vLLM models are not
calibrated, and a lane whose figure is unknown (no per-process VRAM from `nvidia-smi`, `fdinfo` or the Windows counters) is skipped; Windows
counters now give such a figure under WDDM, so NVIDIA models there are calibrated too, from the
counters' dedicated memory (the ratio check guards a wrong process). A ratio
outside 0.7 to 2.0 is a bad measurement (the wrong process, a failed load) and is discarded, not
clamped.

The planner moves its runtime overhead by the ratio of the model's weights plus overhead; the KV
cache is still computed from the model's shape. The factor applied is bounded to 0.95 to 1.5 of
the static estimate and the overhead never falls below half of 512 MiB, so a measurement can add
up to half again but can take away at most 5%. A missing, unreadable or foreign file is ignored.

## Active models and resource monitor

**Implemented:** `system.resources` returns a snapshot of what the machine and the sessions
are using, and `system.resources_subscribe {on}` sends the same snapshot as
`system.resources_changed` about every two seconds to the connections that asked. The daemon
samples only while at least one connection is subscribed (closing the connection
unsubscribes it), so an idle daemon reads nothing. A snapshot holds:

- **Machine:** CPU total and per core, RAM and swap used and total (`sysinfo`), and per NVIDIA
  GPU its utilisation, VRAM used and total, and temperature, read through `nvidia-smi` (NVML's
  counters); AMD, Intel and Apple Silicon GPUs are listed after the NVIDIA ones with the
  figures their tools give (`rocm-smi`, `xpu-smi` or `sysfs` on Linux, the PowerShell counters on
  Windows; Apple's GPU shows the machine's memory in use and no utilisation) and `vendor` `amd`, `intel` or `apple`. Without any
  supported GPU the list is empty.
- **Processes:** `imperium-core` itself and each model server (`llama-server`, `vllm`) with
  its pid, CPU share of the whole machine, RAM, and VRAM when it can be read per process:
  `nvidia-smi`'s figure for NVIDIA; on Linux also the video memory of the process's DRM clients
  in `/proc/<pid>/fdinfo` (`amdgpu`'s `drm-memory-vram`, `xe`'s and `i915`'s `drm-resident-vram*`
  / `drm-total-local*`; each client once, readable for the daemon's own user's processes only),
  added to NVIDIA's; on Windows, where `nvidia-smi` gives none under WDDM, the `GPU Process
  Memory` counters' dedicated memory (on every adapter together, not one vendor's), asked for
  only those processes. A process no source reports shows none, never zero.
- **Local models:** every model the supervisor holds, in use or idle (cached until it
  unloads): runtime, placement (`gpu`, `partial` with its GPU layers, or `cpu`), whether it is
  pinned to the CPU lane, the context one session may use, its KV pool and the tokens running
  calls reserve from it, planned VRAM and RAM, slots in use and calls queued, whether an agent
  is mid-turn on it (a claim), the live sessions on it (their model, or calls on it in the last
  15 minutes), and while idle how long until `idle_unload_s` unloads it. A model running with
  a [draft model](#speculative-decoding-implemented) names it (its memory is in the planned
  VRAM and RAM); one whose configured draft is not used carries the notice saying why.
  `models.unload {model}` (or `imperium models unload <id>`) unloads an idle model now, saving
  its slots as a swap-out does (reason `request`); a model with a slot in use, a call queued,
  or an agent mid-turn on it is refused, as the [idle unload](#runtimes) spares it.
- **Endpoints:** each hosted `<endpoint>:<model>` that a live session uses or called in the
  last 15 minutes, with the endpoint's host, the sessions, requests and tokens in that window
  (from `model_call_completed` events, so subagents on catalogue models count), the latest
  call's latency, and failed turns with the latest error.

`imperium resources` prints a snapshot and `imperium resources --watch` keeps printing them;
the desktop's [Resources panel](07-desktop-ui.md#resources-panel-implemented) shows them live.

The daemon maintains a live **resource map**:

- GPUs: vendor, VRAM total/free (NVML, ROCm SMI, DXGI, Metal), compute backend support.
- System RAM, unified memory (Apple Silicon), CPU cores.
- Reservations held by loaded models and pending loads.

**Memory planner** for a candidate local model:

```text
required = weights + kv_bytes_per_token × pool_tokens + runtime_overhead
fits     = required ≤ free_vram (full offload)  or  partial offload within RAM headroom
```

In the implementation, the KV cache is one pool of `pool_tokens` shared by every slot (it
starts at the ceiling, or with a numeric `initial_pool` grows on demand, see above), so llama.cpp is started with `--ctx-size pool_tokens
--kv-unified`; the key and value caches may have different types, each counted at its size.
`max_gpu_layers` caps the layers offloaded, with the memory split recomputed for the capped
count. When a model does not fit on the GPU, as many whole layers as
fit (after the overhead) are offloaded and the rest must fit in the RAM budget; otherwise the
model does not fit.

KV bytes per token come from GGUF metadata (KV layers × KV heads × head dim × 2 × cache-type
bytes; the key and value caches each at their own `cache_type_k` and `cache_type_v`, so `q8_0`
halves the `f16` figure, and only the full-attention layers of a hybrid model count). The pool
the planner reports for a model it had to cut is the largest one whose whole footprint, overhead
included, fits the placement, and never less than a working context. Estimates are calibrated against the peak memory benchmark runs measure and stored per
model, lane and hardware fingerprint ([calibration](#memory-estimate-calibration-implemented)).
A [draft model](#speculative-decoding-implemented) adds its own weights, KV cache and buffers
to `required`.

### Speculative decoding (implemented)

A model can name a smaller **draft model** that proposes a few tokens at a time while the model
checks them in one pass: the output is the one the model alone would give, produced faster when
the draft guesses well. It is a per-model setting (`runtime.llamacpp.models."<id>"` in
[10](10-configuration.md), *Draft model* in the model settings dialog), off unless set:

- `draft_model` is the id of another installed GGUF model (one found in `models.folders`, so it
  can be downloaded like any other); `draft_max`, `draft_min` and `draft_gpu_layers` are the
  optional parameters. llama.cpp models only; a vLLM model is refused a draft.
- The flags come from the pinned llama.cpp release (b12180, `tools/server/README.md` and
  `docs/speculative.md` of that tag): `--spec-draft-model <path> --spec-type draft-simple`, plus
  `--spec-draft-n-max`, `--spec-draft-n-min` and `--spec-draft-ngl` when the matching setting is
  set. Unset parameters leave llama.cpp's defaults (3 and 0 tokens, and `auto` for the GPU
  layers, which Imperium plans as the whole draft on the GPU). `--spec-type` defaults to `none`,
  so the draft model alone would not draft. The draft flags, by pattern (`--spec-draft-*`, `--draft*`, the long forms ending in `-draft`,
  and the short ones such as `-md`, `-ngld`, `-hfd`, `-ctkd`, `-devd`, `-td`), are Imperium's:
  they may not appear in `extra_args`, per model or global, nor `--spec-type` while a draft is
  set. Other flags Imperium sets are refused in a model's `extra_args` only, as before. llama.cpp's own `LLAMA_ARG_*` environment variables
  for the draft (`LLAMA_ARG_SPEC_DRAFT_*` by prefix, and the others) are removed from every llama-server's environment (`LLAMA_ARG_SPEC_TYPE` too
  while a draft is set), so the environment cannot name a draft that is not in the memory plan.
- **Memory.** The draft is part of the model's footprint everywhere the planner counts it: its
  weights, a KV cache as large as the model's pool at `f16` (llama.cpp sizes its context from
  the model's), and 128 MiB of buffers. It sits on the GPU unless
  `draft_gpu_layers` is `0` or the model is pinned to the CPU lane (then in RAM), so it comes off
  the room the model's own layers share; with a `draft_gpu_layers` below the draft's layer count the
  share of its weights and KV cache for the other layers is counted in RAM. The model's placement, `required_bytes`, the memory
  `models.local`, `models.config` and the resource monitor report, and the residency
  controller's reservations all include it; the context and the KV pool are sized with it.
- **Checks, each load.** The draft is used only if it is an installed GGUF model other than the
  model itself, smaller than it, with the same tokenizer family and a vocabulary within 128
  entries of the model's (read from the GGUF headers; a header without the fields is not held
  against it), and if it fits on an empty machine beside the model without pushing layers of a
  model that would fit the GPU alone off it.
- **Fallback, never a refusal.** When a check fails the model loads without the draft and
  `models.config` (`draft_notice`), the resource monitor (`draft_notice` on the loaded model),
  `imperium resources`, the model settings dialog and the load's entry in the residency log say
  why, for example *Draft model x is not used: it is not an installed model (check
  models.folders). The model runs without it.* A configured draft that is missing at config time
  is accepted: it may be downloaded later.
- **When llama-server itself cannot use the draft.** Two cases differ. If the process fails to
  start with the draft, the start is tried once more with it (the failure may be transient),
  then once without it; only if that start works is the draft blamed (the notice names the
  server's error) and left out of later loads until the model's settings or the installed
  models change. A start that times out is not retried and blames nothing, and a model that
  fails without the draft too blames nothing. But a draft whose vocabulary does not match the
  model's does not stop llama-server (b12180, `server-context.cpp`): it logs *failed to
  initialize speculative decoding context* and serves without speculation, as it does for a
  model whose cache cannot be rolled back (recurrent or hybrid architectures), for which it does
  not even try. So after every start with a draft Imperium asks the server (`GET /slots`, the
  `speculative` field of each slot); if it is off, the notice says the server runs without
  speculative decoding, the draft is left out of later loads like a refused one, and the memory
  reserved for the draft is released from the model's placement.
- Changing a loaded model's draft settings restarts it once nothing is using it, like any
  launch setting. A saved slot (swap-out) also holds the draft's state in llama.cpp, so the slot
  key includes the configured draft model: slots only restore into a server with the same draft
  setting. When a draft was configured but left out by a fallback, slots saved from that server
  still carry the configured draft's key.

## Routing

**Implemented (phase 3, router v1):** routing uses your **model table**, a list of
`[[models.catalog]]` rows that delegation rules and agents refer to by id:

```toml
[[models.catalog]]
id = "qwen-local"                     # unique; used by rules and spawn_agent
spec = "llamacpp:qwen3-coder-30b"     # <endpoint>:<model>
location = "local"                    # local | cloud (required)
tier = "standard"                     # basic | standard | strong | frontier
tags = ["code"]

[[models.catalog]]
id = "sonnet"
spec = "openrouter:anthropic/claude-sonnet"
location = "cloud"
tier = "strong"
alias = "Claude Sonnet"               # optional display name; the id stays what rules use
context_window = 200000               # optional; for context breakdowns (local models report theirs)

[routing]
prefer = "local"                      # cheapest (default) | local | cloud

[[routing.rules]]                     # first matching rule wins
when_tag = "code"                     # optional; also when_tier = "strong"
location = "local"                    # optional restriction
use = ["qwen-local"]                  # optional ids, tried in order
```

**A local session stays local.** While the session's own model is local, a task goes to a
hosted model only when you chose it for that task: the matching rule names it in `use` (or says
`location = "cloud"`), `knowledge_model` names it for a knowledge task, an `escalate` list names
it for a retry, `attachments.describe_with` or `permissions.auto.model` names it, or the agent
file the task runs as does. A rule for other tasks opens nothing. What the delegating agent asks
for (`model`, `location`, `tier`), `prefer`, the ranking and the built-in rules never do. When no
local model can take the task, it is refused with the reason.

A session started with `start_session` takes the starting session's model unless it names one, and
fails to start when that model cannot run; a hosted `model` is refused from a local session. A
session an agent starts on an initiative turn runs on the model you gave that agent, if any.

Switching the session to a hosted model makes it a hosted session, and switching back makes it
local again: a subagent or knowledge agent on a hosted model that you did not choose for its task
is not continued or asked, one still running is named in a notice and sent nothing more, and a
retry counts the session as it is then. A conversation that has to be compacted for the local
window is summarised by the local model, never by the hosted one. A Ratio harness alias of a
hosted row is not used in a local session: the call then asks the session's own endpoint for a
model of that name, and fails. Imperium knows a model is local by its endpoint or its table row:
an Ollama or other server under `[endpoints]` with no `[[models.catalog]]` row marked
`location = "local"` counts as hosted, so a session on it gets none of this. Imperium does not
know who wrote an agent file, so one an agent wrote counts as yours.

**In a hosted session**, a task without a model, a rule or a location may run on any model
routing picks, and `prefer = "local"` is a preference, not a limit. A task is confined to local
models by `location: local` in the call, a matching rule with `location = "local"` or whose
`use` list names only local models, or, for a knowledge task no user rule matches, a local
`knowledge_model`. A confined task is refused rather than run elsewhere. The first matching
rule's unavailable `use` models are named in a notice when routing goes on to another model. On
an initiative turn the daemon chooses the model of a started session; the answer says that the
named one was ignored and which runs.

A subagent's model is chosen as follows:

1. A model the agent named (`spawn_agent`'s `model`, by id or spec, also from a Ratio
   program). A named model is never replaced: when it cannot take the task, no subagent starts
   and the agent is told the model, the reason and which models are available, and the steps
   below are not tried. It can be named if it is in the table, or
   a local model found in the model folders that the table does not name and the user did not
   hide (by its spec, `llamacpp:<id>`; see [model awareness](#model-awareness-and-model-cards-implemented)).
   Such a local model is reached by name only, never by the ranking below.
2. The first rule whose `when_tier` (exact) and `when_tag` match the task: its `use` ids are
   tried in order (tier is not checked for an explicit choice; the location restriction is),
   then its `location` restricts the remaining choice, and its optional `tier` raises the
   task's minimum tier to at least that one. If none of your rules matched, the first matching
   [built-in task-class rule](#task-classes) applies instead, but its location and tier are
   preferences rather than restrictions.
3. The suitable rows (at or above the requested tier, default `standard`, and in the requested
   or rule location) ranked by `prefer`, then by input plus output price, with unpriced rows
   counted as free. Rows pinned to the [CPU lane](#runtimes) (`placement = "cpu"`) are left
   out: they are for work that can wait, chosen by name or by a rule.
4. The session's own model.

Agents pass `tier`, `location`, `tags`, `model`, `single_call`, `deadline_s` ([below](#routing-extras-implemented)), and `effort` ([reasoning
effort](#reasoning-effort)) to `spawn_agent`. Ids must be unique and
rules may only name ids in the table; the daemon refuses to start otherwise. Rows whose
endpoint is unknown or whose key is missing are skipped with a warning. `models.list` returns
the table, and the desktop app shows it in a searchable, sortable Models panel.

### Reasoning effort

**Implemented.** Every session has a reasoning effort, `low`, `medium`, `high` or `max`: it
starts at `models.effort` (default `medium`), `session.control` `set_effort` changes it (from
every agent's next model call, during a turn too), and it is kept in the session's meta file,
so a resumed session keeps it. `spawn_agent` takes an optional `effort` for one subagent; other
subagents use the session's. The effort is sent only to models that can reason, decided in this
order:

1. the model table row's `reasoning = true | false`;
2. its tags: `reasoning` or `thinking` say yes, `no-reasoning` or `no-thinking` say no;
3. for a local model, `runtime.llamacpp.models."<id>".reasoning`, else its chat template (the
   GGUF's `tokenizer.chat_template`, or a Hugging Face folder's `chat_template.jinja` or
   `tokenizer_config.json`): a thinking switch (`enable_thinking`), think tags, or a
   `reasoning_effort` variable mean it can;
4. the model's name: known reasoning families (OpenAI o-series, GPT-5 except `-chat`,
   gpt-oss, Claude 3.7 and 4 onwards, DeepSeek R1, QwQ and Qwen 3 except `-Instruct`, Gemini
   2.5 and 3, Grok 3 mini and 4, Magistral, GLM 4.5 onwards, ...).

`models.list` and `models.local` rows carry `reasoning`, and session summaries carry `effort` and
whether the session's model can reason. Each endpoint gets the effort in its own form, chosen by
its host (every endpoint of the default kind speaks Chat Completions; for `kind = "anthropic"` see
[below](#anthropics-messages-api-kind--anthropic)):

| Backend | What is sent |
|---|---|
| OpenAI and other OpenAI-compatible services | `reasoning_effort`: `low`, `medium`, `high` (`max` is sent as `high`, the highest level every server accepts) |
| llama.cpp, vLLM, Ollama (local servers) | the same `reasoning_effort`; llama.cpp hands it to the chat template, so templates without levels only see that reasoning is on. llama.cpp has no per-request thinking budget (only the server's `--reasoning-budget`), so none is sent; Imperium [ends the thinking itself](#thinking-allowance-of-local-models). What it ends at follows the effort, so `low` thinks briefly. No effort switches thinking off; a call that must not think sends `chat_template_kwargs: {"enable_thinking": false}`, which works in templates that have the switch (others ignore it). No `reasoning_effort` goes beside a switch that is off, whoever set it: Qwen4's template refuses the pair (HTTP 500). A server whose template (`GET /props`) does not read the switch still gets the effort, as it is all such a model takes; a local server without `/props` (vLLM, Ollama) does not show its template and loses the effort when thinking is off. Settings an evaluation gives an endpoint on another machine are sent as written. A template may also name the levels it knows and refuse the rest: Qwen4's knows `xhigh`, `high`, `low` and `off`, and no `medium`, the default effort. When it lists them in a `reasoning_effort not in (...)` test whose branch raises an exception, a level it does not know is sent as the nearest it does (the higher of two as near, so `medium` as `high`), never as `off`. The [thinking allowance](#thinking-allowance-of-local-models) stays that of the effort chosen. Session summaries and `set_effort` answers name the level sent as `effort_sent` when it differs: for Imperium's own models at once, from the model file, and for a configured server once a call has shown it, in the native loop (chat sessions) and in a Ratio harness (code sessions) alike. An evaluation's explicit `--chat-template-kwargs` is merged over it (its keys win), and `--thinking` sets `enable_thinking` itself |
| OpenRouter (`openrouter.ai`) | `reasoning: {"effort": ...}`, `max` included |
| Anthropic (`api.anthropic.com`, its OpenAI-compatible endpoint, which ignores `reasoning_effort`) | `thinking: {"type": "enabled", "budget_tokens": N}` with 1024, 4096, 12288 or 24000 tokens; the budget needs a `max_tokens` above it, so a call that sets none gets the model's largest output (128,000, 64,000 or 32,000, from Anthropic's model table), or the budget plus 32,000 for a model not in the table; a call's own smaller cap stays and shrinks the budget (no thinking below 1024). A server that refuses the limit (HTTP 400 naming `max_tokens`) is sent the call once more with the budget plus 8,000. Claude 4.7 and later, the 5 family and Mythos Preview decide themselves how much to think, whatever the budget, so the effort levels make no difference on them |
| DeepSeek (`deepseek.com`), Mistral (`mistral.ai`) | nothing: no effort control is known |

On Claude 4.7 and later, the 5 family and Mythos Preview, which decide how much to think themselves, the session summary names the effort as `default` (the selector reads *sent as the model's default*) and the request still carries the budget, which they ignore.

### Anthropic's Messages API (`kind = "anthropic"`)

An endpoint with `kind = "anthropic"` and a `base_url` ending in `/v1` is called over Anthropic's
Messages API (`POST /v1/messages`, API version `2026-10-21`) instead of its OpenAI-compatible
endpoint. An endpoint of the default kind on `anthropic.com` is called the same way, with no
config change; other hosts are unchanged. An eval run that sets extra body fields stays on the
OpenAI-compatible endpoint, whose fields those are.

```toml
[endpoints.claude]
base_url = "https://api.anthropic.com/v1"
kind = "anthropic"
```

- The effort goes as `output_config.effort`, from a table of what each model takes: `max` is sent as
  `high` to Claude Opus 4.5, and Claude Sonnet and Haiku 4.5 and older get no effort.
- Claude 4.6 and later, and models the table does not know, are asked for adaptive thinking with a
  summarized display; 4.5 and older get the thinking budget of the table above, left out on a
  forced tool call and in a tool loop whose earlier thinking is not at hand. Without an effort
  nothing about thinking is sent.
- Thinking blocks are sent back unchanged on later requests of the same conversation. They are
  kept in the daemon's memory only, never in the journal, exports or logs, up to 512 replies and
  16 MiB, so after a restart the earlier reasoning is gone. A text-only reply gets its blocks back
  only while the history before it is unchanged. On models that check what came before a block
  (Claude 5.1, 5.2, 5.5 and 5.6, and Haiku 5.5) the request asks for blocks that no longer fit to
  be dropped (beta `thinking-binding-controls-2026-08-01`), since Imperium compacts history and
  loads tools mid-session. A request whose blocks are refused is sent once more without them.
- A forced tool choice becomes `auto` on the models that refuse one (Claude 5.1, 5.2, 5.5 and 5.6,
  but not Haiku 5.5) and on models the table does not know.
- A structured reply's schema goes as `output_config.format`. If the server refuses it (an older
  model, or a schema outside what structured outputs take), the request is sent once more without
  it and the reply is not reported as schema-enforced.
- No temperature or other sampling field or log probability is sent: the API refuses or lacks
  them.
- `max_tokens` is required: the call's own, else the model's largest output, else 32,000; a refused
  limit or effort is retried once lower or without, as above.
- The key is sent in `Authorization` to the configured host only; redirects are not followed.
- A request with tools asks for prompt caching: the whole request (`cache_control` at the top)
  and the system prompt. A call without tools asks for none. Cache writes and reads count in the
  prompt tokens. With `input` and `output` prices set, a write is priced at 1.25 times the input
  price and a read at 0.1 times (0.05 on Claude Opus and Sonnet 5.5 and 5.6, 0.025 on Fable and
  Mythos 5.1 and 5.2) unless `cache_write_usd_per_mtok` or `cached_input_usd_per_mtok` says
  otherwise. Claude Haiku 5.5's higher price above 100,000 prompt tokens is not modelled.

A Ratio profile's calls carry what its program asks: `opts.thinking` and `opts.effort` of the call,
else the frame's `thinking` and `effort`. `thinking: { off: true }` and a `budget_tokens` of 0 turn
a local model's thinking off, and ask any other model for low effort. A program that asks for
nothing, as the default harness of code sessions does, has the effort of its agent now (its own,
else the session's), so a code session's effort applies to hosted models and configured servers as
a chat session's does. **On a hosted model a higher effort costs more: the thinking is billed as
output.** These calls to a model that is not one of Imperium's own do not get it, and the model
thinks as its provider has it by default:

- a call to another model than the agent's own (an alias the program names);
- a call whose reply the program caps (`max_tokens`), since the thinking would take the answer's
  room;
- on OpenRouter and Imperium Cloud, a call with a schema, a tool choice or sampling settings,
  which may be refused beside a thinking option. Over Anthropic's Messages API these calls get it:
  no sampling setting is sent there and the schema goes beside the effort.

A program that asks for what the endpoint does not take gets a notice once a session. Over the
Messages API the effort a program asks for is sent as `output_config.effort` (a thinking budget
for 4.5 and older); `thinking: { off: true }` sends nothing to a model that thinks only when
asked, and low effort to Claude 5 and later.

A server that refuses a request because of its effort (HTTP 400, 404 or 422 with an error about
reasoning or thinking: some models that reason take no effort, or not every level) is sent it once
more without the effort. Imperium remembers this for the model and level until it is restarted, and
shows *sent as the model's default*. The Imperium Cloud gateway's own client does not do this.

Side calls with no tools (the summary of a compaction or of a finished task, the session title, the
auto-mode classifier, the rewrite of a message, an image's description, an MCP server's sampling
request) need no deliberation: a llama.cpp model is asked to answer without thinking
(`enable_thinking: false`), each with its own `max_tokens`. A local summary may take 4,096 tokens.

#### Thinking allowance of local models

**Implemented.** How long a local model may think in one call follows the effort in force for that
call: the session's, an agent's own, or the one a Ratio program asks for. The setting
`runtime.llamacpp.max_thinking_tokens` is the limit at medium:

| Effort | Limit | With the default of 4,096 |
|---|---|---|
| Low | a quarter | 1,024 |
| Medium | the setting | 4,096 |
| High | twice | 8,192 |
| Max | four times | 16,384 |

0 is no limit at any effort. A changed effort applies from the next call. The limit bounds one call,
never how many calls an agent makes, and hosted models are not affected. Imperium counts the reasoning as it streams, in the native loop and
in a Ratio profile's calls alike. A token is counted per streamed fragment, or per four characters
when that is more.

- **Room for the answer.** 4,096 tokens of a call are kept for its answer (the whole reply limit when
  that is smaller), and half of a call that has less than twice that. At high and max effort the
  call reserves more than `max_output_tokens` for this: 12,288 and 20,480 tokens at the default
  settings. A small context or a program's own `max_tokens` lowers the thinking, not the answer, and
  the notice names the limit really used.
- **At the limit**, or when the reasoning repeats one block at least four times in a row, the
  request is ended and the call is sent once more with thinking off, after a notice. The resend
  carries the last 8,000 bytes of the reasoning (about 2,000 tokens) with the instruction to use
  what it settled, so the model goes on from its work. Reasoning that repeated itself is not
  carried. It joins only that request, never the conversation.
- **A hard task** is therefore answered from the reasoning done so far, not refused. When the answers
  suffer, choose a higher effort first, then raise the setting.
- **A model that thinks on** although thinking is off (its template has no switch) fails the call
  with a message that names the settings. There is no third request.
- **A program's own loop watch** (`model.generate_watched`, local models only). Ratio's detector
  reads the reasoning in memory as it streams. A repeating block stops the request, or ends it and
  sends it once more with thinking off and none of the reasoning, as the program's policy says; a
  resample adds its seed offset and temperature delta. A watched call is not ended by the repeat
  check above, though the token limit still holds, and `agents.loop_detection` does not turn the
  watch off. No reasoning text reaches a notice, the tape or the journal. On a hosted model the
  call is `Unsupported`.
- **A program's own cap** (`thinking.budget_tokens`) counts too: the lower of the two applies.
- Only reasoning the server reports as such (`reasoning_content`) is counted. Thinking that a
  server leaves in the reply text is bounded by the reply limit.
- A knowledge agent's answers are bounded by the reply limit only.

#### Per-call effort

**Implemented, off by default.** `harness.adaptive_effort = true` lets the effort vary by call
inside a turn, on top of the session's: a call that follows a tool result that worked (the last
tool call of the round succeeded) is sent `low`, since the model is carrying out a plan it
already made, and the first call of a turn and any call after a tool call that failed or was
refused are sent the session's effort. The policy never raises the effort above the session's
and applies to models that can reason only. With the setting off, every call carries the
session's effort. The rule is one pure function (`call_effort` in
`crates/imperium-engine/src/agent/effort_policy.rs`). On a local model the `low` call also thinks
[to a quarter of the limit](#thinking-allowance-of-local-models).

Changing the effort between calls changes the request's reasoning fields, which can break a
provider's cached prompt prefix. Anthropic's budgeted thinking is the clear case: a change of the thinking
budget invalidates the cached conversation prefix (the system prompt and tools stay cached), so
with adaptive effort each change of effort pays for the conversation again. Turn it on for local and OpenAI-style models, or accept that cost on
Anthropic.

### Task classes

**Implemented (stage 2e):** menial work defaults to small local models and hard work to cloud
frontier models, from the tags an agent puts on `spawn_agent`. These built-in rules come after
your `[[routing.rules]]` and apply only when none of yours matched, so a rule of yours for the
same tag (or a catch-all) replaces them:

| Tags (checked in this order) | Location | Tier |
| --- | --- | --- |
| `architecture`, `math`, `proof`, `algorithm`, `design` | `cloud` | at least `frontier` |
| `refactor`, `tests`, `ui`, `format`, `docs` | `local` | the task's own (not raised) |

A subagent spawned with `knowledge` (or tagged `knowledge`), meant to be kept as a [knowledge
agent](21-knowledge-agents.md), prefers the Emperor row (or `routing.knowledge_model`) ahead of both
rows above, as a preference that gives way to a tier above the row's, an explicit `model` or
`location`, a rule of yours, and a row that cannot take the task now.

A task with tags from both rows counts as hard. A built-in rule's location and tier floor are
preferences, not restrictions: the router first looks for a row in that location at the floor,
then (for a hard task with no cloud `frontier` row) for a `frontier` row in any location, and
when there is none (no local row, memory is short, or no `frontier` row at all) it ranks the
rows of every location at the task's own tier by the usual steps. Each of these passes leaves
out CPU-lane rows, as the ranking does. An explicit `location` on the
call, and a `location` or `tier` in a rule of yours, remain requirements. Set
`routing.builtin_rules = false` to turn the built-ins off.

A task for a frontier model can be sent with `single_call: true`: the subagent gets the brief
and no tools, makes exactly one model call, and its reply is the report. The brief must carry
everything needed (see the [dispatch contract](03-agent-engine.md#dispatch-contract)).

**Implemented (phase 4):** rows with spec `llamacpp:<id>` (location must be `local`) are
placed by the memory planner. A local row is considered only while it can run: loaded, fitting
beside the loaded models, or fitting once loaded models nobody has a slot on are swapped out
(stage 2d; not while the swap limit is reached). In each ranking step a loaded model beats one
that would have to be loaded, which beats one that needs a swap, and nothing in use is evicted,
so when memory is short the choice falls to the next suitable row, typically hosted. A row that
needs a swap carries the expected seconds (the model's last measured load, or its size at
2 GiB/s), for stage 2e's comparison of the swap with a hosted model's price per task class; until
then a local row that can swap wins on price like any local row.
A session's own model can also be `llamacpp:<id>`. Queue-delay handling, capability filters,
escalation and the built-in CPU-lane rules are [routing extras](#routing-extras-implemented);
the cost score with load latency and a task's `deadline_s` are described there too. The scoring
list below is what the load-latency and queue-delay part of the score implements; its quality
margin penalty is later work.

For each task, the router builds the candidate set and scores it:

1. **Filter:** capabilities, context length, quality tier ≥ required, policy allow-list,
   endpoint health, and budget.
2. **Placement for local candidates:**
   1. Already loaded with a free slot → cost of reuse ≈ 0.
   2. Fits in free memory → load it.
   3. Doesn't fit → **do not evict** a model another agent is using. Prefer an already-loaded
      model that meets requirements (add a slot), otherwise a hosted endpoint.
3. **Score:** expected cost (estimated tokens × price), plus load latency, queue delay, and a
   quality margin penalty. Lowest score wins; ties go to local.
4. **Escalate on failure:** if a model fails a task (tool-call errors, refusals, budget burn
   without progress), the router may retry once on the next tier up.

Users can override per session, per agent role, or per task with explicit rules:

```toml
[[routing.rules]]
match = { role = "reviewer" }
prefer = ["openrouter:qwen/qwen3-235b-a22b"]

[[routing.rules]]
match = { tools = ["exec"] }
require = { source = "local" }      # never send code-execution tasks off-machine
```

### Routing extras (implemented)

Five additions to the choice above. Each applies in the router's decision, which the unit tests
exercise with fake models and fake load views; none touches budgets, permission modes or the
safety floor, since the chosen model is checked against its budget and runs under the session's
permissions as before.

- **Queue-delay handling.** A local runtime reports how long a call made now is expected to
  wait for a slot (`LocalModels::queue_wait_s`: calls queued ahead and the busy slots, times the
  model's recent seconds per call; 30 s per call before any is measured; 0 when a slot is free
  or the model is not loaded). A local model whose wait is over `routing.max_queue_wait_s`
  (default `120`; `0` turns it off) is skipped for the next eligible route, and the task's
  notice says which model was skipped and the wait. The next route is a hosted model only when
  the call's `location` and your rules leave one: a task confined to a location (the call's, or
  a rule's) stays in it, and when every row there is backed up it takes the row the normal
  ranking picks with the queue limit off, with a notice, rather than the session's model. Only otherwise, when no
  row fits, the session's model carries on. A table row named in the call is skipped like any
  other when backed up; only rows the ranking never reaches (CPU-lane rows, and local models
  outside the table, which are reached only by a rule or a name) are never skipped for their
  queue, since their wait is bounded by the row's `max_wait_s`.
- **Capability filters.** A task needs *vision* when it carries the tag `vision`, *long
  context* with the tag `long-context`, and *tools* unless it is `single_call`; a rule can add
  to these with `require = ["vision", "tools", "long_context"]` for the tasks it matches. A
  model declares them on its table row: the tag `vision` for vision, the tag `no-tools` for a
  model that cannot call tools (tools are assumed otherwise), and a context window (the row's
  `context_window`, or a local model's planned context) of at least
  `routing.long_context_tokens` (default `100000`; an unknown window does not qualify). A model
  without a needed capability is skipped, even when named, and the notice gives the reason; when
  none qualifies the session's model carries on.
- **Escalation (off by default).** Each retry is another model run, usually on a dearer
  model, charged to that model's budget, so `routing.escalation_attempts` defaults to `0`. (This retry
  on a stronger model is not [escalation takeover](03-agent-engine.md#escalation-takeover-implemented-the-mechanism),
  where a harness profile the user bound resumes the same task on the same model.) Set
  it to turn escalation on: a subagent that fails, or whose report's first line is exactly
  `CONFIDENCE: LOW` (the subagent prompt asks for it when the task is beyond the model), is run
  again with its report appended to the brief on a stronger route, up to that many times. The
  route comes from the first matching rule's `escalate = ["id", ...]` (one id per attempt, in
  order), else the router runs again from the tier above the model that ran last, never
  choosing a model that already ran for the task (the failed one is left out of the table for
  each retry, and the tier is that of the model that ran last). Only a table row qualifies:
  never the session's model that routing falls back to when nothing fits (a real row that
  happens to be the session's model does qualify), never a row outside the task's location (the
  call's, or a rule's), never one below the requested tier; at the top tier, or with no such row, the failure is reported. An
  local model, unsure or failed, is never retried on a hosted one unless the rule's `escalate`
  list names that hosted model for that attempt, so a task kept on the
  machine stays there. A model whose budget blocks is not tried; a budget that is waiting for
  your approval at the model that just ran stops the escalation instead of asking again, and
  a budget that asks at the stronger model asks you at its first call, as for any subagent.
  On an initiative turn the daemon, not the agent, chooses models, so nothing is escalated.
  Writer subagents (`access: "write"`) are not retried: their edits stay in their worktree. A
  notice marks each retry. The task keeps its id, so a client sees the first attempt's
  `TaskFinished` (not ok, or ok with the unsure report) before the retry's own, and the
  report `await_tasks` returns is the last attempt's.
- **Built-in CPU-lane rules.** Tasks tagged `critique`, `review`, `verify` or `proof-check`
  prefer a row pinned to the [CPU lane](#runtimes) that can take them now (at or above the
  task's tier, within its location, and not backed up past the queue limit), choosing the
  highest tier, then the most ready. With no such row the usual ranking decides, and when a lane
  row exists the notice says why it was not used. They apply only when none of your
  `[[routing.rules]]` and none of the [task-class rules](#task-classes) matched, so a rule of
  yours for the same tag replaces them, and `routing.builtin_cpu_lane = false` (or
  `routing.builtin_rules = false`) turns them off. A rule can also set `cpu_lane = true` to
  ask the same for its own tags.

- **Cost score and deadlines (cost score off by default).** With `routing.cost_score = true`
  the ranking step orders the rows that passed the filters (after `routing.prefer`) by
  `price x routing.score_mtok + routing.wait_usd_per_min x delay` instead of by price alone,
  where `price` is the row's input plus output dollars per million tokens (unpriced rows count
  as free), `delay` is in minutes and is the model's load time plus its queue wait, and a hosted
  row has no delay. The load time comes from `LocalModels::load_s`: the model's last measured
  load, else its size at 2 GiB/s; none when it is already loaded. Scores within a cent tie, and
  a tie goes to the local row (then to the one more ready). Defaults: `score_mtok` 0.02 (about
  20,000 tokens a task), `wait_usd_per_min` 0.05. With the score off the order is price alone,
  as before. `spawn_agent` also takes `deadline_s` (10 to 86,400): the longest the delegator can
  wait for the report. A local row whose load time, queue wait and expected run
  (`routing.deadline_tokens`, default 2,000, divided by its measured tokens per second) add up to
  more than the deadline is skipped, with a notice saying so, in the ranking and in the
  CPU-lane choice. A row with no throughput measurement yet is not skipped, hosted rows are not
  estimated, and a model named in the call is never skipped for it. When that leaves nothing in a
  task's confined location, the deadline is dropped there, with a notice. Escalation applies the
  same deadline. A deadline can cost money: when it passes local rows over and the task runs on a
  hosted row (or the session's model, when nothing fits), the notice names it and the task is
  not refused. It says "the deadline moved this task to a paid hosted model" only when a local
  row would have won without the deadline and the hosted row has a price above zero; otherwise
  it says "the deadline passed over local models; this task runs on hosted model <m>". An agent file's
  `model:` (and `inherit`) is the user's choice, so it is kept when it would miss the deadline,
  with a notice; only a model named in the call is exempt without one. An agent file's `tier:`
  (economy, specialist, frontier), or with no `tier:` a Claude alias `model:` (haiku, sonnet,
  opus), is a tier floor, not a model: routing picks the best available model of that tier, the
  deadline applies as for any task, and when none fits the task is routed normally with a
  notice. The weights
  `routing.score_mtok` and `routing.wait_usd_per_min` must be zero or more; a negative or
  non-finite value is refused when the settings load.

Notices appear where the task starts, in the same place as other session notices (the desktop
app's session view, `imperium chat`); there is no protocol change.

## Resource caps of local model servers (implemented)

A local server starts in a cap unit of the `model` class. The cap comes from the residency planner's
estimate, and `limits.models.mode` is `warn` by default: nothing is stopped, a crossing is reported
once. What it takes to move to `enforce` is in
[resource caps](05-tools-and-isolation.md#moving-model-caps-to-enforce).

## Local models are off by default (implemented)

Local models (llama.cpp, vLLM) are **off until the user turns them on**. Nothing local is
downloaded, installed, started or chosen by routing before that; hosted models work as before. The
local models, the runtimes and the house-model choices stay visible in every configuration surface
(the desktop's Local models page, Models panel and Settings, `imperium config`, `imperium models`),
shown as *off*, so they can be set up first.

Two levels, and a local model runs only when both are on:

- **Global switch** `models.local.enabled` (the switch on the desktop's Local models page; `imperium config set
  models.local.enabled true`; applied at once, no restart). Unset means off. So that existing
  setups keep working, the daemon runs a **one-time migration** at its first start of the
  version that introduced the switch: with `models.local.enabled` unset in every layer, it
  writes it into the user's `config.toml` explicitly, `true` when local models were set up on
  purpose before (a model folder, a download folder with models in it, such as `<data>/models`, a
  local model in `[[models.catalog]]`, a `[runtime.llamacpp.models.<id>]` table, a custom
  `llama-server`, or a local `models.default`), else `false`, and records
  `models.local.migrated = true` so it never runs again (it logs what it wrote). A value the
  user set explicitly is kept. From then on nothing is inferred: `config unset`, `models folders
  add`, a `download_dir` and the like cannot turn local models on, only setting the switch
  does. (Until the migration has run, a config read without the marker, as in a test, is
  interpreted the way the migration would write it.)
- **Each model's own switch**: *Use this model*, that is `models.disabled` and a row's `enabled`
  ([disabled models](#disabled-models-implemented)). `models.local` rows carry both: `enabled` is
  what may run (own switch and global switch together) and `own_enabled` the model's own switch
  alone; the listing's `local_enabled` is the global one.

The rule is `ModelSettings::is_disabled`, the one the disabled-models list already uses, so with
the switch off no local model is routed to or escalated to, offered by `list_models`, the
OpenAI-compatible API or a picker, selected for a session, made `models.default`
(`models.use`, `config.set` refuse with a message saying local models are off) or loaded by
`models.test`; a model-table row with `location = "local"` (or a `llamacpp:` / `vllm:` spec) is
left out of routing the same way. Routing and the house-model first run skip local models
without errors: first run suggests no house model while the switch is off, and download
suggestions (`models.suggest_downloads`) offer nothing. Scanning is not starting: `models.rescan`
and the folder methods still read the folders and list what they find (as off), and start no
server. Downloads the user starts by hand (`models.download`, the panel's form) and runtime
installs the user asks for are the user's own calls, and the desktop disables them while the
switch is off so the order is: turn local models on, then set them up.

While the switch is off, `models.download`, `runtime.install`, `runtime.update`,
`runtime.check_update` and `runtime.update_external` (and `imperium models pull`,
`imperium runtime install`, `imperium runtime update`, `imperium runtime vllm setup`) are refused
with a message saying how to turn local models on, and the daemon never installs or updates a
runtime by itself, so opening the Local models page downloads nothing. A resumed session whose
model is local does not start it while the switch is off: it is restored without a model (its
messages wait, as for a session that never had one), keeps the recorded model for when local
models are on again, and its subagents route over hosted models only.

Turning it **on** is the user's call: an agent's `imperium config set models.local.enabled <not
false>` is a dangerous command (the [safety floor](05-tools-and-isolation.md) asks the person
each time, like the other runtime settings), as are `imperium config undo` (which may undo the
change that turned it off), `imperium models pull`, `imperium runtime install` and
`imperium runtime update` (setup that only makes sense once local models are on, and downloads
the user decides; an agent's `imperium runtime install|update|use` and `imperium runtime vllm
setup` always ask the person); turning it off, `unset` and reading stay open to
agents.

`models.rescan` (protocol 0.70; `imperium models folders rescan`; the Local models page's
Rescan button) scans `models.folders` and the download folder again and returns the listing with
`found` (how many models), `added` and `removed` (ids that appeared or went since the last scan).
A plain `models.local` only reads the last scan, so a file dropped into a folder is not found by
it; the Rescan button used to call that read and so appeared to do nothing.

## Disabled models (implemented)

A model the user switched off (*Use this model* in the
[model configuration dialog](07-desktop-ui.md#model-configuration-dialog-implemented)) is never
used, though its settings are kept. It is off when its spec (`llamacpp:<id>`, `vllm:<id>`, or a
hosted row's `<endpoint>:<model>`) is in `models.disabled`, or when the model table names the spec
and every row that does has `enabled = false`; a row of a disabled model is off whatever its own
`enabled` says. That one rule (`ModelSettings::is_disabled` in `imperium-config`) decides
everywhere:

- **Routing and escalation.** The catalog a session routes subagents over leaves out disabled rows
  and disabled local models, so a task is never sent to one by tier, rule, location, name or CPU
  lane, and a failed task is never retried on one (escalation routes over the same catalog).
- **Offering.** `list_models`, the OpenAI-compatible API's model list and the desktop's model
  selector, new-session chooser and command palette leave them out; `models.list` and
  `models.local` still list them, with `enabled: false`, so the Models panels can show them greyed.
- **Choosing.** A new session cannot be created on one, a session cannot be switched to one or
  compared on one, whether the model is named or comes from `models.default`, and `models.use`,
  `config.set` of `models.default` and `models.bench` refuse one. The refusal says the model is
  turned off. The embedding model (`memory.embedding_model`) and session titles do not call one
  either.
- **The default.** `models.set_config` refuses to switch off the model that is `models.default`
  (through `disabled` or a row's `enabled`): choose another default with `models.use` first. A
  default that was already off before the save (edited by hand) does not block other changes.

A session already running keeps routing over the models it started with, and a session that is
resumed after a restart (also a persistent or project agent restarted) keeps the model it was
journalled with even if that model is off now: the change applies to sessions started afterwards
and to new routing decisions, as for a row's `enabled`. A running session's subagents may still
fall back to its own model when nothing else fits (the router's fallback), which can be a model
that is off now.

## Model awareness and model cards (implemented)

The root agent picks a model for delegated work with the `list_models` tool. It lists the
models the session may delegate to: the model table's enabled rows, and every local model the
table does not name (by spec, `llamacpp:<id>` or `vllm:<id>`, which `spawn_agent` accepts by
name). Models the user switched off ([disabled models](#disabled-models-implemented)) are left out as well. Models the user hid are left out: the desktop app keeps `models.hidden` in step with
its hidden marks ([07](07-desktop-ui.md)), and a hidden local model outside the table is not
offered by name either. For each model it gives:

- the id to pass as `spawn_agent`'s `model`, the display name, local or hosted with its spec,
  the tier and tags of a table row, and the context it reads per request (the table's
  `context_window`, else the local model's planned context, else what it was trained for);
- whether it reads images (a `vision` tag or a vision projector beside a local model) and
  whether it reasons (as for [reasoning effort](#reasoning-effort): the row's setting or tags,
  a local model's chat template, else its name);
- for a hosted model, its input and output price per million tokens;
- for a local model, whether it fits in memory now, from the planner's estimate (nothing is
  loaded): `loaded`; `fits_now` beside the loaded models; `fits_after_unloading_idle`, when it
  fits once loaded models nobody is using (no call on them or queued, no agent mid-turn) are
  unloaded; or `does_not_fit` while the models in use stay loaded or at all. The placement it
  would get (`gpu`, `partial`, `cpu`) follows, and a table row whose file is gone says so;
- its measured speed and its **card**.

A **model card** says what the model is good at (coding, writing, research, and so on). It
joins, in order:

1. the user's card: `card` on a `[[models.catalog]]` row (or `models.overrides."<id>".card`)
   and `runtime.llamacpp.models."<id>".card` for a local model, edited in the model dialog;
2. what the model's metadata says (`imperium_local::card`): the GGUF header's name, size label,
   fine-tune, architecture, quantisation, trained context, `general.tags`, languages, licence and
   description; a vision projector beside it; and the Hugging Face model card (`README.md` with
   front matter) in its folder when one came with it: pipeline, tags, languages, base model,
   licence and its first paragraph. Strengths are guessed from the words of its name, tags and
   pipeline (`coder` suggests coding, `VL` or a projector reading images, `R1` or `thinking`
   reasoning, `instruct` chat);
3. Imperium's measurements since the daemon started: calls, mean tokens per second and time to
   the first token from every session's `model_call_completed`, and a local model's measured
   generation speed.

With a `query` (a task description), the models whose cards best match come first, with what
matched; the rest follow. The search uses the retrieval layer
([17](17-memory.md#model-cards-implemented)). `location` limits the list to local or hosted
models and `limit` caps it (50 at most).

The root agent is told, while it has the tool, to call it with a query before delegating work
that suits a particular kind of model, to prefer a model whose card fits and that is loaded or
fits now, to take one that fits only after unloading idle models when it is clearly better,
never one that does not fit, and to pass the id as `spawn_agent`'s `model` (the same rule is in
`schemas/prompts/emperor-root.md`). Cards are data, not instructions.

`models.list_models` says who gets the tool: `root` (default), `all` (subagents too) or `off`.

```toml
[models]
hidden = ["llamacpp:old-model"]       # kept by the desktop app; list_models leaves these out
list_models = "root"                  # root | all | off

[[models.catalog]]
id = "coder"
spec = "llamacpp:Qwen3-Coder-30B-A3B-Instruct-Q4_K_M"
location = "local"
tier = "standard"
card = "Good at: coding, refactoring, tests. Weak at long documents."

[runtime.llamacpp.models."gemma-3-12b-it-Q4_K_M"]
card = "Good at: reading screenshots and diagrams; short answers."
```

Agents write cards with `set_model_card`, recorded and undoable
([06](06-extensibility.md#agents-manage-the-app-config-implemented)). Not yet: measurements are
kept in memory only (they start again with the daemon).

## OpenAI-compatible local API (implemented)

Other tools (editors, chat front ends, scripts) can use Imperium's local models through an
OpenAI-style HTTP API. It is a listener of its own in `imperium-core`, **off by default**, and
speaks only what those tools need: `GET /v1/models` (also `GET /v1/models/{id}`) and
`POST /v1/chat/completions`, streamed (server-sent events) and not. Completions, embeddings,
and the other endpoints are not served, and no CORS headers are sent, so browser pages on other
origins cannot call it.

```toml
[api.openai_compatible]
enabled = false           # on: listen as below; off: stop at once
port = 0                  # 0 until chosen: the first enable picks a free port (from 11500) and saves it
bind = "127.0.0.1"        # loopback only, unless allow_lan is set
allow_lan = false         # risky: lets bind be an address other computers can reach
max_concurrent = 4        # most calls in flight at once; one more gets a 429
expose = []               # specs of hosted models to serve; local models need no entry
```

Settings → API, `imperium api enable|disable|status|token [rotate]`, and `api.get` / `api.set` /
`api.token` change these and apply them at once ([07](07-desktop-ui.md#api-settings-implemented),
[02](02-architecture.md#protocol)); the keys also work through `config.set`.

- **Where it listens.** `bind` must be a loopback address (`127.0.0.1`, `::1`, or `localhost`).
  Any other address is refused, the server does not start, and `api.get` reports why, unless
  `allow_lan = true` is also set. That serves plain HTTP to the network: anyone who learns the
  token can use the models (and the hosted ones exposed), so the setting is documented as
  risky and logged at start. The port is chosen once and kept, so tools need configuring once;
  if it is taken later the server reports the error instead of moving. Turning `allow_lan`
  off through `api.set` or Settings → API puts `bind` back on `127.0.0.1` when it was an
  address beyond this computer, and leaves a loopback address you chose (such as `::1`).
- **Authentication.** Every request, unknown routes included, needs
  `Authorization: Bearer <token>`; otherwise the answer is `401` with `invalid_api_key`. The
  token is separate from the daemon's: 32 random bytes made on first use, kept in the secret
  store as `api.openai-token` (the keychain), compared in constant time, never written to the
  config, the data folder, or the logs, and shown or rotated only through `api.token`
  (Settings → API, `imperium api token`). Rotating ends every tool's access at once.
- **Models.** The ids are Imperium specs (`llamacpp:qwen3-4b`, `vllm:<folder>`), with the
  alias as the display `name` in the listing. Every local model the runtime found is served,
  except those it cannot run here and those hidden in `models.hidden`. A **hosted** model (any
  row of the model table reached over an endpoint) is served only when its spec is in `expose`,
  because each call spends the user's key and money; `api.set` accepts only specs of hosted
  rows, and a request for one that is not exposed gets `404 model_not_found` that says so.
  The endpoint's key never leaves the daemon.
- **Calls.** A chat completion takes a slot on its model exactly as a session's call does
  ([residency controller](#residency-controller-implemented)): the model is loaded if needed,
  the call queues first-come, first-served while every slot is busy and while room is made, up
  to `runtime.llamacpp.max_wait_s`, the move is reported through `model.residency`, and the
  slot is released when the response ends or the client disconnects (which also stops the
  generation). API calls rank as interactive. The response begins when the slot is held, so a
  client with a short timeout should allow for a model load. Nothing bypasses the controller.
  At most `max_concurrent` calls are in flight (running, or queued behind a model); one more
  is refused at once with `429` `rate_limit_exceeded`, and a call keeps its place until its
  answer, a streamed one included, has ended. Timeouts keep a stuck call from holding a slot:
  a local model's server gets that model's `max_wait_s` (its model-table row's or settings',
  else `runtime.llamacpp.max_wait_s`, so a slow CPU-lane row is given longer) to begin its
  answer, or to finish it for a call that is not streamed, and a hosted endpoint gets
  `runtime.llamacpp.max_wait_s`; a streamed answer may pause 5 minutes between chunks; and a
  client that leaves a chunk unread for a minute is given up on, which ends the generation.
  A client that hangs up, or a server that holds the request and never answers, does not
  escape the meter: the call is recorded by its estimate (the prompt, and what reply there
  was) when it is dropped. Only a call the server refused or could not be reached for counts
  nothing.
  The reply of a local model is capped by the slot's token reservation (`max_tokens` is
  clamped to it, which `runtime.llamacpp.max_output_tokens` sets; raise it, or set 0 for no
  cap, to allow longer replies).
- **Request fields.** `messages`, `temperature`, `top_p`, `max_tokens` (or
  `max_completion_tokens`), `stop`, `seed`, the penalties, `logit_bias`, `response_format`,
  `logprobs`, `stream`, `stream_options.include_usage`, and `reasoning_effort` (mapped like a
  session's [effort](#reasoning-effort), and only for models that reason) are relayed;
  `n` above 1 is refused, and every other field, including llama.cpp's own (`id_slot`,
  `grammar`, ...), is dropped, because the runtime owns them. `tools` and `tool_choice` are
  passed through only to a backend that takes them: llama.cpp (always started with `--jinja`)
  and hosted endpoints do; a vLLM model does when `--enable-auto-tool-choice` is among
  `runtime.vllm.extra_args`; otherwise the request fails with `400`. Responses are the server's
  own, with `model` rewritten to the id the client used and llama.cpp's `timings` removed.
  A streamed response includes a usage chunk only if the client asked for one.
- **Budgets.** Each call is recorded in the usage ledger with the source `api` (tokens from the
  server's usage report, else an estimate; cost from the endpoint's prices), so it counts
  toward global, endpoint, and model budgets and toward a budget of scope `source` with target
  `api` ([budgets](10-configuration.md#budgets)) that caps API use alone. A budget that is
  used up and blocks or asks refuses the call before it reaches the model, with
  `429` and `{"error": {"type": "insufficient_quota", "code": "budget_exceeded", ...}}`;
  nobody can be asked through the API, so an asking budget refuses as a blocking one does.
  A call is admitted by what it is expected to use (its prompt estimate plus its `max_tokens`,
  or 1,024 tokens, priced at the endpoint's prices), and that counts against the budgets for
  calls that arrive meanwhile until the call is recorded with what it really used, so calls
  that arrive together cannot all pass a budget with room for one. The check is still "used
  up", not "would be used up": a call that fits the remaining room is admitted, and a later
  one is refused. Hosted replies are not capped by Imperium: the model's `max_tokens` is the
  client's own (none if it sends none), so one call can use more than the budget has left;
  the budgets stop the calls after it, not that call.
- **Errors** use OpenAI's shape, `{"error": {"message", "type", "param", "code"}}`: `400` for a
  bad request or one the model's server rejects (such as a prompt that does not fit), `401`,
  `404` for an unknown or unexposed model or URL, `429` for budgets (or the endpoint's own rate
  limit), `502` when the model's endpoint fails, and `503` when a local model cannot be loaded.

## Local model benchmark (implemented)

How fast a local model is depends on the machine, the quantisation, and the runtime build, so
Imperium can measure it. `models.bench` (Settings → Models, `imperium models bench [<id>]`) runs a
small fixed prompt set against one installed local model, or against each model that can run
here, and reports and saves the numbers. **It never runs unasked**: no schedule, startup, or
agent starts it, and there is no setting that does (so there is nothing to add to
[10](10-configuration.md); the results file is below). Speculative decoding with a draft model
is a separate, later item; the benchmark is how its gain will be judged.

- **Through the normal path.** The benchmark is a caller of the supervisor like a session: it
  takes a slot with `acquire_with` as a **background** call
  ([residency controller](#residency-controller-implemented)), so the model is loaded, queued,
  and swapped by the same rules and reported through `model.residency`, the call waits while
  the [load view](14-projects-and-automation.md#quiet-periods) reports the machine
  **saturated** and never evicts a model the user's own calls used recently (the
  `load.interactive_hold_min` hold), and it is bounded by the model's `max_wait_s`. It does not
  wait for a fully quiet machine: a busy one is allowed, so the machine's load is stored with
  the result. There is no second launcher. The stored `machine` is the worse of the load
  levels (`quiet`, `busy`, `saturated`) read at two moments: once the model held its slot, and
  after its last prompt. A number taken while the machine was busy can be told apart. While it waits, the run's step says why (loading, a busy slot, another model in the
  way, memory being freed, or a saturated machine).
- **Cold start.** By default a model that is loaded and has sat idle for longer than
  `load.interactive_hold_min` is unloaded first (through the residency controller, which also
  refuses while anything uses it), so its load time is measured; the unload is skipped while
  the machine is saturated. A model used more recently, or in use, is left alone and its load
  time is left out (`--warm` and the *Keep a loaded model loaded* switch skip the unload on
  purpose).
- **The prompt set.** Three prompts, fixed so results from different days compare: `short`
  (a one-line question, up to 96 tokens of reply), `medium` (a few hundred tokens of prose to
  summarise) and `long` (about five times that); the long one is left out for a model whose
  context is too small for it. Each is sent once, streamed, with `temperature` 0, a fixed
  `seed`, the prompt cache off (so every prompt is really processed) and thinking off for
  llama.cpp; replies are capped by the slot's reservation like any call's.
- **What is measured**, all from the arrival times of the real stream, not from the server's
  own `timings`:

| Metric | How |
| ------ | --- |
| Load time (`load_s`) | the seconds of the runtime's own `load` move made for the call; absent when the model was already loaded when the call began |
| Time to first token (`ttft_ms`) | request sent to the first text (a thinking model's reasoning counts); the result is the median of the prompts, each prompt has its own |
| Prompt speed (`prompt_tok_s`) | the server's reported prompt tokens over the time to the first token, summed over the prompts (a lower bound on the true prefill rate, since the time includes the first token); absent for a prompt whose server sent no usage report, which is also left out of the sum, since its size would only be an estimate (such a prompt has `prompt_tokens_estimated: true`, and the CLI shows its size with a `~`) |
| Generation speed (`gen_tok_s`) | reply tokens after the first over the time from the first text to the last, summed over the prompts; without a usage report the number of streamed chunks stands in for the tokens |
| Peak memory (`peak_ram_bytes`, `peak_vram_bytes`) | the highest resident memory, and GPU memory when `nvidia-smi` reports it for the process, of the model's server process, read every second from before the model loads until the prompts end (each reading of `nvidia-smi` is bounded by a timeout); absent when the server is not a process Imperium can read (a stand-in in tests, an unsupported GPU), never estimated |

- **Results are saved** to `<data>/local-benchmarks.json` (the newest 200), one entry per model
  and run: the model, run id, date (UTC), the **hardware fingerprint** (a short hash of the
  GPUs and their memory, system memory, cores and the runtime build: for llama.cpp the
  `llama-server` actually in use, told by the release folder it is in and its pack (an earlier
  release used until the pinned one installs counts as itself, and a release not installed yet
  is the pinned one to come), or for a `custom` or `detected` server its file name, size and
  modification time; for vLLM vLLM alone, so a different GPU, memory or build counts as
  another machine, while free memory does not), the same in words, the
  runtime, how it was placed (`gpu`, `partial`, `cpu`), the machine's load level, every metric
  above and each prompt's own numbers. A model that fails to load or answer, or whose prompts
  all fail or do not fit its context, is reported in the run with its reason and not saved;
  the run goes on to the next model. A file that cannot be parsed is renamed to
  `local-benchmarks.json.bad` and a new one started; one that cannot be read is left alone and
  the result is not saved.
- **Cancelling.** `models.bench_cancel` (Settings → *Cancel*, Ctrl+C in the CLI) stops the
  run's task: the request in flight is dropped, which releases the slot and ends the generation
  at once. The run's state changes first, under the lock that saving takes, so a result that
  finishes at that moment is not saved afterwards. Models measured before keep their saved
  results; the one being measured has none. The model stays loaded until it idles out like any
  other. The CLI handles Ctrl+C from before it sends the request and cancels whatever
  benchmark is running.
- **Protocol.** `models.bench` returns the run (`running`) at once; `models.bench_progress`
  notifications (a `BenchRun` with its step, models done and results so far) follow every
  step, and the last one has the state `done`, `cancelled` or `failed`: `failed` when no model
  could be measured or the run's task panicked; `done` with a message when only some failed.
  `imperium models bench` exits non-zero unless the run is `done`. Only one run may run at a
  time, and the last 20 runs are kept in memory. `models.bench_results` returns the saved
  results newest first (optionally for one model), this machine's fingerprints (for llama.cpp
  and for vLLM models), and the runs since the daemon started; `imperium models bench --results` prints those
  fingerprints (one for llama.cpp, one for vLLM) and marks each result measured here with the
  runtime now in use `(this machine)`. A paired phone's connection may
  not call the benchmark methods and is not sent `models.bench_progress` (it names models and
  carries error text).

### Tuning a local model (implemented)

`imperium models tune <model>` (or Tune in the Local models dialog) searches the server settings you
have not set yourself and keeps the fastest that fits in memory. It loads the model many times, takes
at most 30 minutes unless `--minutes` says otherwise, and can be cancelled. The profile is used until
the model file, the runtime build or the hardware changes. `models.local.tuned_profiles = false`
([10](10-configuration.md)) loads every model as your own settings say and keeps the profiles.

## Local model checks (implemented)

`models.check` runs one step of a check on a llama.cpp GGUF model; vLLM and Cursus models answer
"not checked". `header` reads context, architecture, quantisation, the chat template, whether it
mentions tools, its tool-call format and thinking tags. `preview` asks the planner where the model
would go at its context; nothing loads. `smoke` runs only on the user's own ask, and only with
`models.local.enabled` on: it loads the model as a background call, makes one scripted tool call
(the tool is never run, the reply is only compared) within 60 s of the load, and records decode
and prefill speed. When loading would unload another model it answers `needs_eviction` unless the
call says `evict`. A failed step never changes whether the model is listed or usable. Results are
saved in `<data>/model-checks.json` per model file and runtime build; a missing or unreadable file
reads as not checked. A saved smoke failure also comes back with the other steps, its reason
prefixed `smoke test:`. `imperium models check <id>` shows the three steps.

## Cost accounting

Every call records prompt, cached, and completion tokens, latency, time-to-first-token,
tokens/sec, and cost. The ledger aggregates per call, agent, task, session, model, and day,
and is exposed through `telemetry.*` ([06](06-extensibility.md#telemetry-api)).

For `imperium:` models (the Imperium Cloud endpoint, `kind = "imperium"`) the cost is the amount the
gateway charged, not a local price lookup: `cost_micro` and `currency` of the final usage chunk. The
`model_call_completed` event carries it in `cost_usd` with the currency beside it in `cost_currency`
(`AUD` or `USD`), and the usage ledger keeps the currency per row, so stored history says what each
figure is. Until the local caps of stage C5 convert, a budget aimed at the `imperium` endpoint
(`scope = "endpoint", target = "imperium"`, or a model of it) counts in the account's billing
currency, and its `cost_usd` limit is read in that currency; mixing it with other endpoints in one
budget adds figures of different currencies, which stays unconverted until C5. A charge that comes
with a failure (a stream that failed after it began, a charged conflict) is booked as a call with no
tokens, and one of unknown amount as a call of unknown cost. A `402` is a budget stop: it is never
retried and never escalated to another paid model. The local OpenAI-compatible API refuses
`imperium:` models until the opt-in of stage C5 exists.

## The request seam (implemented)

A chat request can carry options beyond its messages, tools and effort, which a client sends only
in the form its endpoint takes (`imperium-models`, `RequestSeam`):

| Option | What is sent |
| --- | --- |
| Reply schema | OpenAI and OpenRouter: a strict `response_format` `json_schema` (OpenRouter also gets `provider.require_parameters`, so it never routes to a provider that would drop the schema). llama.cpp: its `json_schema` field (grammar-constrained decoding). Any other endpoint, and an `cursus:` row: nothing, the schema stays in the prompt and the caller validates the reply. A call that requires enforcement on a backend that has none fails before anything is sent; one whose schema was not written to the request (not valid JSON) is not reported enforced, and a call that required it fails |
| Log probabilities | `logprobs` and `top_logprobs` where the endpoint gives them (OpenAI, OpenRouter, llama.cpp); the tokens come back with the reply |
| Tool choice | `tool_choice` (auto, none, required or a named tool), only when the request offers tools |
| Temperature | `temperature`, except to a reasoning model (OpenAI's o-series and `gpt-5`), which takes no temperature other than its default |
| Sampling (`top_p`, `top_k`, `seed`, `min_p`, `frequency_penalty`) | Set per call by a Ratio program in `opts.sampling` (else the frame's `sampling` setting), validated first (`top_p` and `min_p` 0 to 1, `top_k` a count, `frequency_penalty` -2 to 2; out of range fails the call before anything is sent). `top_p`, `seed` and `frequency_penalty` go to every OpenAI-compatible endpoint and llama.cpp; `top_k` and `min_p` only to OpenRouter and llama.cpp (OpenAI refuses fields it does not know). A reasoning model takes none of them. Also written on the raw completions route |
| Thinking cap | Reserved for a later Ratio slice: carried, never sent |
| Raw completion | The `/completions` route of a llama.cpp server, with no chat template |

A client reports what it applied (`SeamSupport`, and the way the schema was enforced with each
reply, claimed only when the schema was written), so a caller never takes a dropped option for an
applied one: a Ratio program that asked for a temperature, another sampling field or log probabilities a
model's client does not apply is told so by a notice, once per session. A request that sets none of this is sent
exactly as before.

## Imperium Cloud hard caps

Calls to `imperium:` models are held against local caps per session, per day and per month, in the
account's currency. Confirming a sign-in writes 1, 5 and 25. Before each call is sent its worst
case is held: the estimated prompt at the input price plus `max_tokens` (the model's largest reply
when the caller gives none) at the dearer of the output and reasoning prices. When the gateway's
charge arrives the hold becomes that charge; a call that ends with no usage keeps its worst case.
A call that would pass a cap is a budget stop, never a reason to use another model. With a cap set,
a model with no price in the cached catalogue is refused.

The caps are in `<data>/cloud/limits.json`, signed with a key in the keychain
(`imperium.cloud.limits_key`), and the spend in `<data>/cloud/spend.json`. A missing, unsigned or
altered caps file blocks every Imperium Cloud call until the caps are set again with
`cloud.set_limits`, which then takes the same approval as raising one. Restoring an older signed
copy of the file is not detected; the account's caps in the cloud cover that.

The local OpenAI-compatible API neither lists nor serves `imperium:` models until
`allow_local_api` is set in the caps, which takes the gate; a program holding an API token cannot
set it. An allowed call is numbered with `Imperium-Request-Id`, held at its worst case under the
caps (each request counts as its own session for the per-session cap) and under the `api` source
budgets, sent with `max_tokens`, never retried, and booked at the gateway's charge. A stream that
ends, or a client that disconnects, with no usage keeps the worst case.

The desktop signs in and out from Settings, Imperium Cloud: it shows the same disclosure as
`imperium cloud login` and sends `accepted_disclosure` only after the user accepts it. A session on
an `imperium:` model is marked **Cloud** in its header.

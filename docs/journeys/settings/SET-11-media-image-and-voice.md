# SET-11: Media (image generation) and voice (transcription)

Persona: user generating images and dictating prompts; mouse and keyboard.
Goal: choose the image backend (OpenAI-style or ComfyUI) and its model/endpoint/workflow, and set push-to-talk transcription (hosted or local whisper) with all its options.
Entry state: Settings -> "Speech" (transcription and voice) and "Images and video" (image generation) open on a connected app with default values (fixture F-DEV).
Preconditions: A ComfyUI server or an images endpoint; for local voice a `whisper-server` binary and a model. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Speech" or "Images and video", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control, (the recording key and mode are in Settings -> "Keyboard") under the sub-headings "Images", "Voice" (speech engine, voice, speed, auto-read, code blocks, language, live transcripts) and "Speech to text" (transcription and the local whisper). Agents may set `media.image.backend`, `media.image.model` and most `voice.*` rows; endpoints, URLs, workflows and binaries are user-only. |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |

Effects to confirm

- Voice: the voice picker lists the engine's voices (Kokoro from `voice.voices`, the system's own for `os`) with the chosen voice's licence and attribution under it; `piper` and `hosted` keep a text field. "Preview" reads a fixed sentence with the current engine, voice and speed and turns into "Stop preview"; a failure is announced under the row; closing Settings stops it. A change applies to the next utterance without a restart.
- `media.image.*`: an agent asked for an image calls the image tool via the chosen backend; wrong endpoint gives a tool error naming the setting.
- `voice.transcription` hosted/local: SES-03 steps 7-9 transcribe via the chosen path.
- `voice.local.*`: binary, model (or download with `voice.local.download`, repository and file), GPU auto/off, threads, language, idle stop, start timeout, ffmpeg convert, extra args: change and dictate; the whisper process starts and stops as configured.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `media.image.backend` | Image backend | select | openai, comfyui | user or agent |
| `media.image.endpoint` | Image endpoint | text | The [endpoints] entry for the openai backend. | user only |
| `media.image.model` | Image model | text | Model for the openai backend. | user or agent |
| `media.image.comfyui_url` | ComfyUI URL | text | ComfyUI server for the comfyui backend. | user only |
| `media.image.workflow` | ComfyUI workflow | text (typed path, no picker) | API-format ComfyUI workflow containing {{prompt}}. | user only |
| `voice.transcription` | Push-to-talk transcription | select | hosted, local | user or agent |
| `voice.speak.engine` | Speech engine | select | auto, kokoro, piper, os, hosted | user only |
| `voice.speak.voice` | Voice | select with Preview | the engine's voices; "Engine default" | user only |
| `voice.speak.rate` | Speed | number | 0.5 to 2.0 | user only |
| `voice.speak.auto_read` | Read replies aloud | toggle | off by default | user only |
| `voice.speak.read_code` | Read code blocks | toggle | | user only |
| `voice.input.mode` | Recording key mode | select | push, toggle | user only |
| `voice.input.key` | Recording key | text | empty keeps the app's own | user only |
| `voice.language` | Voice language | text | a language tag, or auto | user only |
| `voice.partials` | Live transcripts | select | local transcription only | user only |
| `voice.local.binary` | whisper-server | text (typed path, no picker) | The whisper.cpp whisper-server executable for local transcription; found on PATH when empty. | user only |
| `voice.local.model` | Whisper model | text (typed path, no picker) | The ggml whisper model file (such as ggml-base.en.bin) for local transcription. | user or agent |
| `voice.local.download` | Download the whisper model | toggle | With no model file set, download voice.local.model_file from voice.local.model_repo on Hugging Face the first time local transcription is used. Off: nothing is downloaded. | user only |
| `voice.local.model_repo` | Whisper model repository | text | The Hugging Face repository the model is downloaded from. | user only |
| `voice.local.model_file` | Whisper model file | text | The file in that repository to download. | user only |
| `voice.local.gpu` | Whisper on the GPU | select | auto, off | user or agent |
| `voice.local.threads` | Whisper threads | number | CPU threads for whisper-server; 0 lets it choose. | user or agent |
| `voice.local.language` | Whisper language | text | A language code such as en, or auto to detect it. | user or agent |
| `voice.local.idle_stop_s` | Stop whisper after idle (seconds) | number | Seconds without a transcription before whisper-server stops and gives its memory back; 0 keeps it running. | user or agent |
| `voice.local.start_timeout_s` | Whisper start timeout (seconds) | number | Seconds whisper-server may take to load its model before starting is abandoned. | user or agent |
| `voice.local.convert` | Decode recordings with ffmpeg | toggle | Start whisper-server with --convert so compressed audio is decoded by ffmpeg, which must be installed. The app records WAV and does not need it. | user or agent |
| `voice.local.extra_args` | Whisper extra arguments | list, one per line | Extra command-line arguments for whisper-server. | user only |

Success criteria

- Every row above was changed, observed, reset and re-checked after restart; the daemon file (shown under Settings -> Data and changes "Config file") contains exactly the changed keys while set and none after reset.

Edge and error branches
| Step | Condition (SRP) | Expected result and recovery |
| 2 | Invalid value (text in a number row, out-of-range, bad path or secret name) | The number row ignores non-numbers and reverts; the daemon refuses other invalid values and a danger notice shows its message; the row keeps the typed text until reload (suspected S-02: it should revert) |
| 2 | Empty text/number | Sends null: default returns |
| 2 | Environment variable or project file sets the key | Badge "set by an environment variable" / "set by the project" / "set in the model configuration"; after editing a notice "<key> is set by an environment variable, a project file, or the model configuration, which wins." |
| 2 | Daemon not connected | Pane shows "Connect to imperium-core to change these settings." and rows are disabled |
| 2 | Agent-settable key changed by an agent | Appears in Settings -> Data and changes when logged (POL-04); the row updates on reload |
| 5 | Browser preview | User-only keys fail with an error from the app bridge (S-01) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-4 | Tab through rows; Space toggles; select opens with Enter; text commits on Enter/blur; list fields commit on blur | Each control has the row label as its accessible name; switches announce on/off; enum selects announce value | muted descriptions 4.5:1; "set by..." badges 4.5:1 | stays on the edited control; the "reset" link is reachable next in order |

Variants

- Viewports 1440x900, 1024x700, 560x800 (rows stack, controls full width); light, dark, reduced transparency, forced colours; Interface scale 200%.

What changed

- 2026-12-27 VOICE/A11Y.s: a voice preview is announced as "Reading aloud"; each consent's Remove names its service; not yet walked.
- 2026-12-27 VOICE/T-UI.s: the voice rows sit under "Voice" with a voice picker and Preview. Not walked.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Rows now sit under sub-headings (S-19). Not walked.

Speech: Settings, Speech lists the hosted services speech is always allowed to (each with Remove) and, on a computer with no system voices, shows "No system voices found" with the Linux fix (speech-dispatcher).

## Speech on the Local models page

The Speech group shows the installed `whisper-server`, each catalogue whisper model with its
checksum (Download asks first, with source and size), and a row per voice server with its state,
memory and device.

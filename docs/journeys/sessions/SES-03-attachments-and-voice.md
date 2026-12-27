# SES-03: Attachments, paste, drag-and-drop and push-to-talk

Persona: user sharing a screenshot and dictating a prompt; mouse and keyboard.
Goal: attach files three ways, understand how the model will receive them, and dictate text into the composer.
Entry state: open session; a vision model and a non-vision model available; speech-to-text configured for the voice branch (Settings -> Media and voice, `voice.transcription`).
Preconditions: image and text files on disk; microphone permission; for local transcription a whisper-server and model (SET-11).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Attach by button | Click paperclip "Attach files" (tooltip "Attach files (or paste, or drop them here)") | File dialog; chosen file shows as a chip in the "Attachments" list; while uploading the chip is "Uploading" |
| 2 | Attach by paste | Paste an image from the clipboard in the message box | Image chip with thumbnail |
| 3 | Attach by drop | Drag a file over the composer | Composer shows the dragging state; drop adds a chip |
| 4 | Read the delivery note | Hover a chip | Title shows the path and how the file reaches the model (vision, or described by another model, or as text/reference) |
| 5 | Remove one | Click "Remove <name>" on a chip | Chip disappears; if it came from an `@` mention the token is removed from the text |
| 6 | Send | Enter | Message goes with ready chips only; chips clear; attachments appear in the transcript |
| 7 | Push-to-talk by key | Hold the push-to-talk key (default Ctrl+Space) with focus in the session panel | Status strip "Recording 0:03 - release to transcribe, Esc to cancel" with a dot; release shows "Transcribing..." then the words land in the message box (not sent) |
| 8 | Talk by mic button | Press the mic button (label "Talk"; while recording "Recording: press to transcribe") by pointer, Enter or Space, then press it again | It toggles start/stop in both key modes; while the microphone is live "Recording" with an icon shows above the message box and in the window title bar (and a detached panel's header), and nowhere once it stops |
| 8a | Choose the dictation language | Pick a language in the "Dictation language" menu beside the mic button | The choice persists (`voice.language`); with an English-only model and a non-English language, pressing the mic records nothing and names a multilingual model |
| 8b | Live text (`voice.partials` on, local transcription) | Record and speak | "Provisional: ..." in italic with a dashed border above the message box, updated about every 1.5 s (an ellipsis after 20 s); the draft is unchanged until release, then the final text is inserted; Esc discards it |
| 9 | Cancel | Press Esc while recording | Recording discarded; status strip disappears |
| 10 | Read a reply aloud | Press the speaker button "Read this reply aloud" on an assistant message | It is spoken; the button becomes "Stop reading this reply" and stays in sight; a failure shows its reason under the message |
| 11 | Stop it | Press the button, Esc, Ctrl+Shift+., send a message or start recording | Speech stops at once; Esc closes nothing else |
| 12 | Auto-read | Turn on "Read replies aloud" (`voice.speak.auto_read`, off by default) and send a message | The finished reply of the focused session is read once; replies of other sessions and loaded history are not |

Success criteria

- Sent message lists exactly the attachments that were ready; failed chips never send.
- Dictated text is inserted at the box and is editable; nothing is sent automatically.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | File larger than "Largest attachment (MiB)" (`sessions.attachment_max_mib`) | Chip fails with a reason; can be removed; send still works with the others |
| 1 | Model cannot see images and `attachments.describe` off | Chip says it will not be seen (delivery label); with describe on a describing model summarises it |
| 3 | Dropping a non-file (text) | Ignored |
| 1,3 | Window connected to a server | Same actions: the app uploads the file (name only, never its path). The chip shows the percentage; Remove cancels. The finished chip's tooltip says it is kept with the session and deleted with it |
| 1,3 | Window on a server older than chunked uploads | The button and drop keep the "cannot be attached on a server yet" message; paste and mention still work |
| 6 | A chip is still uploading | Send disabled until all uploads finish (comments alone can send) |
| 7 | Push-to-talk key "Off (mic button only)" | Key does nothing; the mic works |
| 7 | Recording key mode "toggle" | One press of the key starts, the next stops; it also stops by itself after the longest recording (default 120 s) with a notice; Esc cancels |
| 7 | First use of a hosted transcription host | A card names the host and that audio is sent, with Allow once, Always for this endpoint and Cancel; Cancel sends nothing; Settings, Media and voice lists "Always" grants with Remove |
| 7 | Microphone refused | The message names the setting of this operating system |
| 7 | Switch session or close the window while recording | The microphone is released; nothing is sent |
| 7 | No speech-to-text set up | Status strip "Speech-to-text is not set up. Turn it on in Settings -> Media and voice, then hold the microphone again." with Dismiss (no configuration keys); a window with no usable microphone says "This window cannot use a microphone..." instead of "Not supported" (S-04) |
| 7 | Microphone denied | Error strip with the microphone message, Dismiss |
| 7 | Key chosen collides with a rebound shortcut | In Settings -> General the key is refused: "<key> is used by the <action> shortcut. Change that shortcut in Keyboard first." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1,5 | Paperclip and each chip's Remove button are Tab stops | "Attach files"; chips list "Attachments"; "Remove <name>" | chip text 4.5:1 | after remove, focus moves to a sensible neighbour (check) |
| 7-9 | Key hold needs no mouse; mic button toggles on Enter/Space | Recording strip is a `status` region; mic exposes `aria-pressed` | recording dot is not the only signal (text too) | focus stays in the box |

Variants

- Width 560: chips wrap. Light/dark. Reduced motion: no pulsing dot (check).
- Push-to-talk key: the default (Ctrl+Space), a chosen combination such as Ctrl+Shift+J or F9 (SES-11), Off.

What changed

- 2026-12-27 VOICE/E2E: desktop journeys J23 (dictate by holding and by toggling, cancel, hosted consent, refused microphone) and J24 (read aloud, stop, auto-read interrupted by a recording) cover these steps on the fake daemon; not yet walked on a real machine.
- 2026-12-27 APP-UPLOAD-SERVER: attaching and dropping work in server windows, with progress and cancel; not yet walked.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-27 VOICE/A11Y.s: "Reading aloud" is announced once per start; the recording clock is silent and a failure is an alert; the consent card takes focus on Cancel (Esc cancels, focus returns to the message); Tab goes message, dictation language, mic; not yet walked.
- 2026-12-27 VOICE/T-PLAY: speaker button, stop keys and auto-read (steps 10-12); not yet walked.
- 2026-12-27 VOICE/CAP: WAV capture, toggle mode and the recording indicator; not yet walked.
- 2026-12-22 FU-a/ptt: the push-to-talk key is any free combination the user chooses; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: step 7 "no speech-to-text" branch: plain messages that name the next step (S-04). The mic button is still drawn when speech-to-text is off (open, see the shell-1 report).

## First dictation on this computer

1. With no `[media.transcription]` and nothing installed, record a message.
2. A card names what is missing (`whisper-server` or a whisper model), its source and size, with
   Install and Cancel. Nothing has been downloaded. Cancel leaves it so.
3. Install fetches and checks it; the next recording is transcribed on this computer.

# SHL-10: The Terminal panel: shells of the open session, links, paste and leaving by keyboard

Persona: developer running a command beside a session; mouse first, then keyboard only.
Goal: open a terminal in the session's folder, run a command, keep it across a reload, open a link it printed, and leave the terminal without a pointer.
Entry state: a session open on this computer. The Terminal panel is closed by default.
Preconditions: F-DEV, desktop app only (method A); `terminal.enabled` on.
Replaces: none.

Steps

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| 1 | Open the panel | Ctrl+Backquote, or Settings -> Panels -> "Terminal", or the command palette | The Terminal panel shows "No terminal open", the note that shells end about 10 seconds after Imperium closes, and one "New terminal" button |
| 2 | Start a shell | "New terminal" | A tab "1: <shell>" and the shell's prompt; the keyboard is in the terminal |
| 3 | Run a command | type `echo hello`, Enter | The command and its output; Ctrl+K reaches the shell, not the command palette |
| 4 | Copy and paste | select text, Ctrl+Shift+C; Ctrl+Shift+V (Cmd+C, Cmd+V on macOS) | The selection is copied; the paste arrives. Several lines in a shell without bracketed paste ask "Paste several lines?" first |
| 5 | Open a link | `echo https://example.com`, click the link | The address shows under the screen on hover; "Open this link?" shows the address and site; "Open link" opens the browser, "Cancel" does nothing |
| 6 | A second shell | "New terminal" (+), switch tabs, close one (x) | Each tab keeps its own output; a closed tab's shell ends |
| 7 | Reload | reload the window | The same terminals with their earlier output |
| 8 | Exit | type `exit` | The tab reads "exited"; "The shell exited with code 0." with "Restart" |
| 9 | Leave the terminal input by keyboard | Shift+Tab | Ordinary reverse focus navigation moves focus to the previous control; Tab still reaches the shell for completion |

Variants and failures

- No session: "No session open" with "New session".
- `terminal.enabled` off, a remote runtime, a remote daemon, a trusted main-context mod, Windows older than 1809: the panel says why in words; where no terminal is running it offers "Try again" or "New terminal".
- Output that asks to write the clipboard, show an image or report a window title does nothing.
- A link of another scheme, or a `file:` link outside the session's folders: "Link not opened." with the reason; inside them, "Open this file?" then the Files panel.
- Viewports 1440x900, 1024x700, 560x800; light, dark, reduced transparency, forced colours.

What changed

- 2027-01-01 PANELS-RESIZE: F6 no longer leaves the terminal. Shift+Tab uses ordinary focus navigation to leave the terminal input while Tab remains shell input. Walk not yet done.
- Terminal panes stage 5: journey created; not yet walked.
- 2026-12-23 train 0.2.546: `apps/desktop/e2e/terminal.spec.ts` now covers steps on typing, Backspace, one-line and several-line pastes and a prompt with wide characters that wraps, in Chromium and WebKit with a fake shell. Not walked in the app with a real shell.

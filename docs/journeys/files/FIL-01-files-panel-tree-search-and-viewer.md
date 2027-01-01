# FIL-01: The Files panel: tree, quick open, viewer, find, go to line, header menu and every state

Persona: developer reading what an agent touched; mouse first, then keyboard only.
Goal: browse the open session's folders, open a file by tree or by name, read it with search and go-to-line, copy its path, and understand each empty or failing state.
Entry state: a session open in an environment with a git folder containing text, Markdown, an image, a binary file, an ignored folder (for example `node_modules`) and a file over the size limit. Files panel is closed by default.
Preconditions: F-DEV. Browser preview works for everything except "Reveal in folder" (desktop app only).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the panel | Settings -> Panels -> "Files", or Ctrl+K "Open Files" | Panel "Files": a search box (aria "Find a file", placeholder "Find a file by name, or name:line"), a tree "Folders of the session" and a viewer area; with nothing open the viewer says "No file open - Pick a file in the tree, or find one by name, to read it here." |
| 2 | Walk the tree | Click a folder row or press Right/Enter on it | Folder expands, listed a folder at a time ("loading" row then entries); roots are the session's folders, the first marked as the working directory; Left collapses; Up/Down move; rows are `treeitem`s with level and position |
| 3 | Open a file | Click a file, or Enter on it | File opens in the viewer (line numbers, syntax colours, editable when Imperium Core allows it, else read-only with the reason, aria "Contents of <name>"); Enter from the keyboard also moves focus into the viewer; the row is selected |
| 4 | Back to the tree | Press Esc in the viewer | Focus returns to the tree's current row |
| 5 | Quick open | Type "main" in "Find a file" | Listbox "Matching files" with matches (and "Keep typing to narrow the list" when truncated); Up/Down move (wrapping), Enter opens, Esc clears the list (a second Esc clears the text); "No files match this search." when none |
| 6 | Open at a line | Type "main.rs:42" and Enter | The file opens scrolled to line 42, which is marked |
| 7 | Find in file | Header menu (the panel's options button) -> "Find in file" | CodeMirror search bar in the viewer; next/previous match, case and whole-word options; Esc closes it |
| 8 | Go to line | Menu -> "Go to line" | Small prompt for a line number; Enter jumps and marks the line; an out-of-range number goes to the last line |
| 9 | Other menu items | Menu -> "Refresh"; "Show ignored files" / "Hide ignored files"; "Copy path"; "Copy relative path"; "Reveal in folder" | Refresh re-lists the tree and re-reads the open file; ignored folders appear or disappear; paths go to the clipboard (confirm with a paste); Reveal opens the file manager (desktop app only) |
| 10 | Markdown | Open a `.md` file | Source and rendered preview side by side; remote images are not loaded ("Remote image not loaded: <name> (<host>)" with "Open in browser"); a link asks first (dialog "Open this address?" with Address, Host and Link text, "Open in browser" and Cancel); unsafe HTML is sanitised |
| 11 | Image | Open a `.png` | Image shown; one over the limit shows "Image too large to show" with a note and the size |
| 12 | Binary | Open a binary file | "Binary file" with the reason and size; no viewer |
| 13 | File changed on disk | Edit the open file outside the app, use "Refresh" | New content shown; if the file vanished, "Could not read the file again" with "Try again" |
| 14 | Comment on a selection | Select text in the viewer or in a Markdown preview | "Comment on selection" popover (textarea "Comment", placeholder "Comment on this..."); saving adds a comment above the session composer (SES-02 step 9) |
| 15 | Present | Open a `.md` file, press F5 (or the "Present" button); Right, Left, Space, Page Down, Home, End, a number then Enter; F; Tab; Esc | A slide at a time over the whole window, announced "Slide 1 of 3"; split at `---`, `***`, `___`, or before level 1 and 2 headings when there is none; Tab stays inside; "Full screen" (desktop app) fills the screen and leaving restores it; Esc returns focus to the source with the slide's first line marked; editing the file keeps the current slide |
| 16 | Edit and save | Open a writable text file, type, press Ctrl+S | "● Unsaved changes" shows on typing and goes on save; Ctrl+Z after a save shows it again; find and replace works; a secret file asks once, an agent configuration file asks every time and shows the diff |
| E1 | Edit, tabs and save | Type in a writable file, Ctrl+S; switch tabs with the arrows; close an unsaved tab | A dot marks unsaved text; closing asks "Save", "Don't save" or "Cancel"; "New file" creates an empty file |
| E2 | Change from outside | Let another program change the open file | Saved text updates with a notice; unsaved text offers "Merge", "Compare", "Use file", "Keep mine" |
| E3 | Editor settings and theme | Settings -> Editor | Auto save, wrap, tab width; an imported VS Code theme recolours the open editor |

Success criteria

- Every file kind is shown or explained; keyboard-only flow tree -> viewer -> tree works; the open file and expanded folders survive a panel move or reload of the window (record what is restored).
- A file the session changed says "Changed in this session" beside its name; *Show diff* opens the Review panel at that file's first changed line: the row is unfolded and focused, its name stays in view above the line when the panel has the height, and nothing moves when both already show. If a crowded rail hides Review, the rail scrolls to the pane and its divider when both fit. For a taller pane it scrolls just far enough to show the requested diff and its filename when there is room.
- A link that leads to the Files or the Review panel (a path in the transcript or the terminal, *Open file*, *Show diff*) gives that panel a usable height in its stack, the other panels sharing the rest. Only the panel the last link led to has it, and only until the user moves a divider of that stack: the drag starts from the heights as drawn, so nothing snaps. Sizes the user set and folded panels stay as they are. In a window too narrow for the panel's column it opens as a sheet; Esc returns focus to the link that opened the first sheet, also after *Show diff* swapped the Files sheet for the Review sheet.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | No session open | "No session open - The Files panel reads the folders of the open session." with a "New session" button |
| 1 | Daemon away | Warn notice "Offline" with "Try again" after reconnect |
| 2 | Folder cannot be read (permission, deleted) | A status row with the error; click or Enter retries |
| 2 | Session with no folders (Home) | Tree empty state naming that Home has no folders (record wording) |
| 3 | File read fails | "Could not read <name>" with "Try again" (only while connected) |
| 3 | Huge text file | Truncation note or refusal (record) |
| 5 | Folder roots over many results | List truncated with the hint |
| 6 | Line beyond end | Clamped to the last line |
| 9 | Menu items disabled | "Find in file" and "Go to line" need an open text file ("Open a text file to search it."); copy items need an open file; "Reveal in folder": "Only in the desktop app."; "Refresh": "The daemon is away." |
| 16 | File changed on disk since it was opened | "Changed on disk" with "Reload"; the typed text stays until then |
| 16 | Not writable, over 4 MiB, a server's file, or the app refuses the save relay | Read-only with the reason; the typed text is kept |
| any | Session remote (SSH, container) | Paths are runtime paths; Reveal unavailable |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-4 | Roving focus in the tree (one tab stop), arrows, Enter, Esc as above | `tree`/`treeitem` roles with level, set size, position, expanded and selected state | selected row not colour only | the viewer content is focusable (`tabindex=0`, `aria-readonly`) and labelled "Contents of <name>" |
| 5 | Combobox pattern: `aria-expanded`, `aria-activedescendant` | "Find a file" combobox; matches announced as options | highlight 3:1 beyond colour | stays in the input |
| 7-8 | Menu and search bar fully keyboard operable | search field labelled | match highlight visible without colour (outline) | Esc returns to the viewer |
| 11-12 | States are empty-state blocks with titles | title and body read | icon decorative | n/a |

Variants

- Panel docked, detached and in a narrow sheet (560px); light/dark and forced colours (syntax colours may be lost: text must stay legible); code text 50%-300%; wrap code on and off; e2e `files.spec.ts`, `comments.spec.ts`, `markdown.spec.ts` cover parts of this.

What changed

- 2027-01-01 PANELS-RESIZE: step 1 drops the removed Ctrl+Shift+F panel shortcut. The viewer's F6 exit was also removed; Esc then Tab remains its keyboard exit. Walk not yet done.
- 2026-12-27 66/E3a: editing and saving (step 16). Not walked.
- 2026-12-20 UX-JOURNEYS/map-fix-r1: journey added (the critic found the Files panel had none).
- 2026-12-23 LAND-547: links between the Review and Files panels. Not walked.
- 2026-12-23 SHOWDIFF/836: *Show diff* scrolls to the first changed line, the panel a link leads to gets a usable height, and at a narrow window it opens as a sheet. Coded check `apps/desktop/e2e/links.spec.ts` at 1440x900 and 560x800. Not walked.
- 2026-12-28: in a narrow panel (about 320 px or less) a notice's buttons sit under its text. The notices above the
  editor scroll among themselves (the keyboard can reach them), so the editor stays in view. For a Markdown file the preview under the source
  scrolls with it.
- 2026-12-27 66/E8: in the desktop app, a text file of a project not yet trusted for language services shows *Trust this project?*. *Trust project* trusts the folder and reads the file again; *Not now* hides the banner for that project until the window closes. Not walked.

## Problems in a file (66/E10a)

1. Open a JSON file with an unclosed brace, in a trusted or untrusted project.
2. After typing stops for half a second a wavy underline and a gutter mark show at the problem.
3. F8 moves to the next problem, Shift-F8 to the previous one, Ctrl/Cmd-Shift-M opens the list.
4. No language server starts for this, and no project trust is needed.

## Paused language servers

When files that decide what a language server runs change, a notice names the project and the
files. **Resume** accepts them and starts the servers again; **Keep paused** closes the notice and
leaves them stopped. Only the desktop app can answer. The notice is a card in the bottom right corner,
and its buttons work with the mouse and the keyboard.

After a restart of the app, opening the Files panel of a paused project shows the notice again.

## Language server problems, hover and completion (66/E11)

1. With language servers enabled, open a source file in a trusted project and type an error: within
   two seconds it is underlined, and fixing it clears it.
2. Problems below the tree lists the problems of each file; a row opens that file at its line.
3. Hover a name for its documentation; type `.` and choose a completion.
4. With servers paused or stopped the last problems show as stale and editing carries on.
5. With `editor.lang.enabled` off, none of this happens and only the built-in checks show.

## Quick fixes and saving with a language server

With a language server running for the open file:

1. Press `Ctrl+.` on a problem. The fixes are listed, the preferred one first; with no server, the list says why.
2. Pick one. The text changes, the tab is marked unsaved and nothing is written. `Ctrl+Z` undoes it in one step.
3. Pick a fix that touches other files. *Review changes* shows one diff each; files that configure the agent are unticked. *Apply* writes the ticked ones; a file changed meanwhile is not written.
4. With the language's format on save set to *explicit* (Rust, TypeScript and JavaScript, Python, Go, C and C++), `Ctrl+S` formats and then saves. A server silent for 2 s leaves the save unformatted, with a note.

## Semantic highlighting (66/E14b)

1. With language servers enabled, open a Rust file in a trusted project: once the server has read
   the project, parameters are coloured and italic.
2. Import a theme with `semanticTokenColors` and choose it: matching tokens take its colours.
3. Set `editor.semantic_highlighting` to `off` and reopen the file: only grammar colours show.

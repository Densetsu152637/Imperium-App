# SES-01: Start a session with environment, model, profile, subfolder, read-only and worktree options

Persona: developer starting work in a git project, mouse and keyboard.
Goal: start a session scoped exactly as intended (right environment, model, profile, folder scope, optional worktree).
Entry state: connected app; one environment "Proj" with a git folder (fixture F-DEV), one usable model, Ratio profiles on.
Preconditions: README fixture F-DEV. A second non-git environment helps the worktree branch.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the new-session view | Projects panel "+ New session" button (or palette "New session in Proj", or Ctrl+K "New session") | View "New session" with line "In **Proj** - <first folder path>"; message box focused |
| 2 | Choose the environment | Footer select "Environment" | Lists environments with first folder as description; Home says "Built in: web files and connectors"; one with no folders says "No folders yet". Choosing updates the "In ..." line |
| 3 | Choose the model | Select "Model" | Options group: defaults first, favourites, hosted rows, local models; with no default also "No model" ("Pick one later; messages wait until then") |
| 4 | Choose the profile | Select "Profile" | Native plus runnable Ratio profiles, the user's default marked "Your default - ..." (see PRF-01) |
| 5 | Narrow the scope | Type a path in "Only this subfolder" (placeholder "Whole environment") | Tooltip "Narrow the session to one folder inside the environment: an absolute path, or relative to its first folder". With text entered, the worktree switch turns off and is disabled |
| 6 | Make it read-only | Switch "Read-only" | Tooltip "The agent can read the folders but never change them; commands need isolation.tier os or container" |
| 7 | Use a worktree | Switch "Start in a new worktree" (git environments only) | Tooltip "Creates a new git worktree and branch for this session, so its changes stay apart from your checkout"; disabled while narrowed |
| 8 | Start | Type the first message, press Enter (or Ctrl+Enter if Settings -> General "Send with" is Ctrl+Enter), or click "Start session" | Session opens; first message shown; footer shows model, profile badge "<Name> profile", permission mode, effort |

Success criteria

- Session summary in the footer/options drawer ("Session options") shows the project and isolation; for a worktree the Worktrees panel lists a new "Session <id>" row; read-only session refuses writes (see SES-04).
- After reload the session is in the list with the same model and profile.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | No environment exists / none chosen | Blocker text beside the form: "Create an environment first (Projects -> New environment)" or "Choose an environment" |
| 1 | Environment has no folder | Blocker "Add a folder to <name> first"; Start button disabled with that tooltip |
| 1 | Not connected | "Not connected to imperium-core"; Start disabled |
| 5 | Subfolder outside the environment / missing | `session.create` error shown in a danger notice above the form; message text kept; Start enabled again |
| 5 | Home (no folders) | Subfolder and Read-only controls absent ("Narrowing needs project folders") |
| 7 | Folder not a git repo | Worktree switch absent |
| 7 | `worktrees.mode` = per-session or off | Confirm whether the switch reflects the setting (suspected issue S-12) |
| 8 | Session create fails (profile refused -32005, model off) | Notice with the daemon message; draft kept |
| 8 | The session opens but its first send fails | The error appears in the app. The original text is available to retry in the newly opened session's composer |
| 8 | Empty message | Start works with an empty message (tooltip "Start the session"), session waits for input |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Autofocus in message box | "First message" | n/a | message box |
| 2-4 | Each select opens with Enter/Space/arrows, Esc closes | Select announces its label and value ("Environment, Proj") | 4.5:1 for option descriptions | Returns to select |
| 5-7 | Tab to input and switches; Space toggles | Switches announce "Read-only, off" etc. | switch states differ by more than colour | normal order |
| 8 | Enter starts; Shift+Enter newline | Status "Working" announced via live region | n/a | focus moves to the session composer |

Variants

- Width 560: footer row wraps, selects keep readable text.
- Send key Ctrl+Enter: placeholder reads "(Ctrl+Enter starts the session)".
- Dark/light, reduced transparency, 150% scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-26 APP-638 adds first-message recovery after session creation in step 8.

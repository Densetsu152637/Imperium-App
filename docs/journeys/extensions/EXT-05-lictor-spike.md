# EXT-05: Lictor spike: grant, confirm and stop control of one window

Persona: developer trying the Lictor spike on Windows. Not part of the app's UI.
Goal: let Lictor read and act on one window, and stop it at any time.
Entry state: a fixture app open (`extensions/lictor/fixtures`), an unlocked desktop.
Preconditions: built `extensions/lictor` workspace.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Start | `lictor "Lictor Fixture Editor"` | Always-on-top window "Lictor is controlling a window" with button "STOP (Ctrl+Alt+F12)", then a "Lictor" question naming the target window, default "No" |
| 2 | Grant | "Yes" | Commands are accepted on standard input |
| 3 | Act | `observe`, then a proposal | A consequential action asks "Allow this action in <window>?" with action, role and name; "Yes" performs it |
| 4 | Stop | Stop button, its close box, or Ctrl+Alt+F12 | Further observations and actions answer "refused:Stopped" |

Success criteria

- After "No" or Stop the fixture does not change.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Elevated window, several or no matching windows | Refused with a message; nothing is read |
| 3 | Another window focused, element changed, desktop locked | "refused:..." and no change; observe again, or restart after a lock |

# SHL-02: Notifications, sounds and the window-title mark

Persona: user running long sessions in the background.
Goal: be told about approvals, finished turns, failures, budgets, downloads, updates and agent suggestions the way they prefer.
Entry state: defaults (sound on approval on, sound on finish off, title badge on, only-in-background on, all notify switches on); OS notifications allowed for Imperium.
Preconditions: F-DEV; a session that will ask for approval and then finish; the window can be moved behind another app.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Notifications" | The 11 rows in the table below, then rows "Try the sounds" (menu "Play a sound": Approval, Finished, Failed) and "Try a notification" (button "Send a test") |
| 2 | Hear the sounds | Menu -> Approval / Finished / Failed | Short two-note chime / falling chime / the finish sound again (a failed turn uses the finish setting) |
| 3 | Test a notification | "Send a test" | A system notification arrives (the OS may ask permission first); if denied the row explains |
| 4 | Approval notification | Send a message that needs approval, then put the app in the background | System notification "needs approval" (on); sound plays if "Sound when an agent needs approval" is on; window title gets a leading dot if "Mark the window title" is on |
| 5 | Only in background | Keep the window focused | No system notification (with "Only when Imperium is in the background" on); with it off a notification shows even when focused |
| 6 | Finished/failed | Let a turn finish, then one fail | "Notify when a session finishes" and "Notify when a turn fails" notifications; sound for finish only if enabled |
| 7 | Budget/download/update/initiative | Trigger each (POL-03 alert, MOD-01 download, SHL-08 update, ENV-04 suggestion) | Matching notification; each can be switched off independently |
| 8 | Click a notification | Click it | The window focuses the relevant session; an agent's notice with no session opens its environment window on "Agents" |
| 9 | Notice raised while no app was open | Let an agent become blocked with the app closed, then open it | One system notification for it on connect; the environment window's "Agents" row shows "(1 unread)" until that section is opened |

Settings covered here (app settings)
`soundOnApproval`, `soundOnFinish`, `titleBadge`, `notifyOnlyInBackground`, `notifyApproval`, `notifyFinished`, `notifyFailed`, `notifyBudget`, `notifyDownload`, `notifyUpdate`, `notifyInitiative`.

Success criteria

- Each switch changes only its own notification type; do-not-disturb of the OS still applies; settings persist.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | OS permission denied | Test row shows why; in-app attention (title dot, badge) still works |
| 4 | Browser preview | Uses the Web Notification API; may need permission; sounds need a user gesture |
| 4 | Several approvals at once | One notification per request or a grouped one (record) |
| 5 | Two Imperium windows | "background" means no Imperium window has focus |
| 6 | Reduce motion on | Attention indicators do not flash |
| any | Sounds muted by OS | No sound; no error |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Switches and the menu reachable | each switch by its row label; the menu "Play a sound" | n/a | after menu item focus returns to the button |
| 4 | The title dot and badge are not the only cue for a screen reader: approvals also announce in the live conversation | read | n/a | n/a |

Variants

- Windows/macOS/Linux notification styles; 560px for the page; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.

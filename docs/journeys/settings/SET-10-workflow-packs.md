# SET-10: Workflow packs and enforcement

Persona: team lead enforcing instruction files; mouse and keyboard.
Goal: enable workflow packs, add folders, choose the bundled pack, set enforcement, and review an update of a pack fetched from an outside source.
Entry state: Settings -> "Agents and workflow" pane open on a connected app with default values (fixture F-DEV).
Preconditions: A custom pack folder (see docs/18-workflow-contract.md) and the bundled Imperium Doctrine pack. Desktop dev build: every key not marked "user or agent" below is user-only and is saved through the app's own connection, so it fails in the browser preview (README S-01).
Replaces: none.

Steps (apply the Settings row protocol, README SRP, to every row in the table)
| # | Intent | Action | Expected visible result |
| 1 | Find the rows | Ctrl+, then "Workflow", or type a row label in "Search settings" | Each row shows its label, a plain description (no key), a "Needs restart" badge when a change applies only after imperium-core restarts, and its control. There is no UI for choosing a pack per session or viewing the manifest beyond tool calls in the transcript (gap G-6). |
| 2 | Change a value | Edit each row in the table below by its control type | Saved without a button: toggles and selects at once, text/number/list on Enter, on blur, or when Esc closes Settings. No error notice. A "Reset" button appears and, for a row marked "Needs restart", the warn notice "Restart to apply" with "Restart now" (desktop app running imperium-core) or the words "Restart it from the desktop app or where it runs" |
| 3 | Prove the effect | Do the proof for each group (see "Effects to confirm") | The behaviour changes as described |
| 4 | Reset | Click "Reset" on each changed row | The row returns to its default (shown as placeholder or "Default" in a select) and the button disappears |
| 5 | Persist | Restart the daemon (Restart now) and reload the app | Values and sources persist; no row falls back silently |
| 6 | See the sources | Scroll below the Workflow rows to "Workflow packs from outside" | With no source: the command `imperium pack add-source <name> <git-url>`. With one (added in a terminal from a local test repository): its name, address, "Nothing pinned yet" or the pinned hash and commit, and "Check for update" |
| 7 | Check | Activate "Check for update" | "Checking…", then "an update is waiting for your decision" with an "Update waiting" badge and "Review update", or "is up to date" |
| 8 | Read | Activate "Review update" | Loosening findings first, then notes, then each file's diff as plain text (no links, no formatting); the sentence that running sessions keep the old version until they restart; a shortened diff shows removed and added lines, no line counts, and offers "Show every line". With nothing to compare with, a "NO COMPARISON" finding says so; for the first pack pinned (the bundled snapshot stops loading) or a pin that could not be verified it is a loosening one, so Accept needs the tick |
| 9 | Accept | With loosening findings tick "I read the changes...", then "Accept update" | Accept is disabled until ticked; the row shows the new pinned hash. If the pending version changed meanwhile, the screen says so, shows the new diff and accepts nothing |
| 10 | Reject | On a new update activate "Reject" | No question; the update is gone and the pinned hash is unchanged |

Effects to confirm

- `workflow.enabled` off: sessions start without manifests.
- `workflow.packs`: add a folder (one per line); the pack appears for sessions (`imperium pack list`).
- `workflow.default_pack`: the pack new sessions use.
- `workflow.enforce` (required-before-action, warn, off): an agent writing a file before loading a required instruction is blocked, warned, or allowed.

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `workflow.enabled` | Workflow packs | toggle | Serve workflow packs and project instruction files to agents. | user only |
| `workflow.packs` | Workflow folders | list, one per line | Workflow folders, such as a clone of Imperium Doctrine. | user only |
| `workflow.default_pack` | Bundled workflow | toggle | With no workflow folders, use the bundled Imperium Doctrine snapshot. | user only |
| `workflow.enforce` | Enforce workflow | select | required-before-action, warn, off | user only |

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
| 7 | The source cannot be fetched, or another call is still changing the pack | A danger notice shows the daemon's message; nothing changed |
| 6-10 | Attached to a server | The sources are listed without Check, Review, Accept or Reject |
| 7-10 | Browser preview | Check, Accept and Reject fail with an error from the app bridge |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-4, 6-10 | Tab through rows; Space toggles; select opens with Enter; text commits on Enter/blur; list fields commit on blur; pack buttons with Enter or Space, each diff is focusable and scrolls with the arrow keys | Each control has the row label as its accessible name; switches announce on/off; enum selects announce value | muted descriptions 4.5:1; "set by..." badges 4.5:1 | stays on the edited control; the "reset" link is reachable next in order |

Variants

- Viewports 1440x900, 1024x700, 560x800 (rows stack, controls full width); light, dark, reduced transparency, forced colours; Interface scale 200%.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/settings-1: step 1: descriptions no longer end in the key (S-20) and rows that apply after a restart carry a "Needs restart" badge (F-03); step 2 notice is "Restart to apply" and Esc saves a typed value; step 4 button reads "Reset"; the config file row is "Config file". Not walked.
- 2026-12-28 FU-d/31-packs-ui: steps 6-10 added for reviewing outside pack updates. Not walked.

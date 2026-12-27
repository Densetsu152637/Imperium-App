# POL-04: Changes made by agents: review and undo

Persona: user who lets agents write model cards or install extensions and wants an audit trail.
Goal: see what agents changed in the app config, and undo a change.
Entry state: an agent has written a model card (`set_model_card`) and installed a skill in a session (permission asked and allowed).
Preconditions: F-DEV; both tool calls allowed once (SES-04).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Data and changes" | Row "Changes by agents": "Model cards agents wrote and mods, plugins, and skills they installed or removed. Permission rules for set_model_card, install_extension, and uninstall_extension decide whether agents ask first."; list newest first; empty state "No agent has changed the app config." |
| 2 | Read an entry | Look at each row | What changed, which session did it (source label), when; "undone" marker for reverted ones |
| 3 | Undo | Undo button on a row | Row becomes "undone"; the model card is removed or the skill is uninstalled; model lists refresh (`onModelsChanged`) |
| 4 | Undo via CLI | `imperium config changes`, `imperium config undo <id>` | Same result as step 3 |
| 5 | Agent-installed items start off | Settings -> Appearance / Connectors | Agent-installed mods and skills are opt-in until you approve (see EXT-02, EXT-03) |

Success criteria

- Undo reverts exactly the recorded change; after reload "undone" persists; the CLI and app lists agree.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | The target was modified after the agent's change | Undo refuses with a reason, or warns (record) |
| 3 | Already undone | No Undo button |
| 1 | Not connected | "Connect to imperium-core to see what agents changed." |
| 3 | Undo of an installed plugin that is loaded in a session | New sessions only; notice about restart (Extensions window (Connectors tab) text "Restart imperium-core for plugin changes to apply to new sessions.") |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2-3 | Undo buttons named with the change (check accessible name includes the item) | read | "undone" text not colour only | after Undo focus moves to the row or next |

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.

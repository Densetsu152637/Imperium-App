# CLI-07: Work with persistent agents from a terminal

Persona: user who drives Imperium without the desktop app.
Goal: add an agent, talk to it, stop and restart it, and manage its notes.
Entry state: a daemon is running; environment "Proj" exists.
Preconditions: a usable model.
Replaces: none.

Steps

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| 1 | Add | `imperium env agent add Proj Planner --model fast --mode plan --effort low` | The agent line; "Added, but not running yet: <reason>" when it cannot start |
| 2 | Look | `env agent list Proj`, `env agent status Proj Planner` | Status with its reason, model, last activity; `status` exits 1 for blocked and not started |
| 3 | Talk | `env agent send Proj Planner "What is left?"` | The turn's final answer; "held: <state>" (exit 0) when it waits; exit 1 with why on a permission request, a question or no session |
| 4 | Stop and continue | `pause`, `resume`, `restart`, `fresh` | "stopped: ..." lines after pause; each prints the new status; fresh keeps the notes |
| 5 | Notes | `notes show`, `notes edit Proj Planner --file note.md` (or stdin, `--entry <id>` to change one), `notes clear` | Notes with when and by whom they changed |
| 6 | Delete and restore | `rm Proj Planner` (asks; `--yes` skips; refused without a terminal), `restore Proj`, `restore Proj Planner` | `restore` without a name lists the deleted agents |

Edge and error branches

| Step | Condition | Expected result and recovery |
| --- | --- | --- |
| any | Daemon older than the command | "the running daemon is older than this command; restart the daemon and try again" |
| 3-6 | Run from an agent's shell tool | `set --mode`, `send`, `resume`, `restart`, `restore`, `fresh` and the notes changes are refused; `pause` is allowed |

What changed

- 2026-12-27 PERSIST-28: journey created; not yet walked.

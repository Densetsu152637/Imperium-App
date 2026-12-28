# CLI-06: Approve a workflow pack package

Persona: developer who uses the bundled Doctrine workflows; terminal.
Goal: read what a pack package is and approve its current hash, so it can run.
Entry state: `ratio.enabled` on, the bundled or a configured workflow pack in use.
Preconditions: a running daemon on this computer.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Approve | `imperium workflow approve pack:imperium-doctrine/review-changes` | The package's folder, hash and trust sites, and a prompt for the first 12 characters of the hash |
| 2 | Confirm | Type them | `approved pack:imperium-doctrine/review-changes`; the package can now run |

Edge and error branches
| Step | Condition | Expected result |
| 1 | Unknown name | An error naming the listed pack workflows |
| 1 | `--remote`, or input or output not a terminal | Refused, nothing recorded |
| 1 | `--hash` that differs from the current one | Refused, with the current hash |
| 2 | Any other answer | `not approved`, nothing recorded |
| - | The package or a sibling it imports changes | Running it says it is not approved; approve again |

What changed

- 2026-12-27 WF-ENG/PACK: journey created; not yet walked.

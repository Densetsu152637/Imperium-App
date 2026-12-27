# CLI-06: Set up and remove the exact calculator's environment

Persona: desktop user who also opens a terminal now and then.
Goal: give the exact calculator its own Python, knowing what is downloaded and where it goes.
Entry state: Imperium installed, the calculator not set up.
Preconditions: a network connection. The pinned `uv` digests must be filled in (until then step 3 refuses).

Steps
| # | Intent | Action | Expected visible result |
| 1 | See where it stands | `imperium cas status` | "not set up" and the command to set it up |
| 2 | Read before agreeing | `imperium cas setup` | Size, source and folder, then `Set it up? [y/N]`; Enter means no |
| 3 | Agree | `y`, or `imperium cas setup --yes` | Progress lines, then "The exact calculator is set up." |
| 4 | Run it again | `imperium cas setup` | "Already set up; nothing changed." |
| 4a | Use it | Start a session and ask for an exact result | The agent calls `cas` without asking; if a protection is missing the session says why the tool is not offered |
| 5 | Remove it | `imperium cas remove` | Asks first; then the environment and the approval are gone |

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | No terminal and no `--yes` | Prints size, source and folder; changes and downloads nothing |
| 3 | Another setup or removal is running | "already running"; try again later |
| 3 | A step fails or is interrupted | No environment is left; run setup again |

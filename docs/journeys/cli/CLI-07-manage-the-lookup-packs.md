# CLI-07: Install and remove the offline lookup packs

Persona: desktop user who also opens a terminal now and then, or a headless user without the desktop.
Goal: put the reference packs on the daemon's computer and take them away again.
Entry state: Imperium installed, no pack installed.
Preconditions: a network connection and published packs (none is published yet, so step 2 installs nothing).

Steps
| # | Intent | Action | Expected visible result |
| 1 | See what there is | `imperium lookup status` | One line per pack with version, state, size and licence |
| 2 | Install one | `imperium lookup install wordnet` | Downloads and checks it, then shows it as installed |
| 3 | Install an optional one | `imperium lookup install <pack> --accept-licence <licence>` | As step 2 |
| 4 | Remove one | `imperium lookup remove wordnet` | Shown as not installed; it is not fetched again unasked |

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | The pack is not published, or a share-alike licence is not cleared | Refused with the reason; nothing downloaded |
| 2 | Not enough free space, or over the 1500 MB budget | Refused before downloading; free space and run it again |
| 2 | The connection drops | Retried; what was fetched is resumed, also by the next run |
| 2 | Wrong size or hash, or a redirect to an address the lock does not allow | Refused; nothing installed |
| 3 | The licence is not accepted | Refused, naming the licence |
| 2-4 | An agent runs the command | Asks you first under the safety floor |

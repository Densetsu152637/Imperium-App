# SET-16: Pair computers and turn worker mode on (Settings -> Machine pool)

Persona: a user with two computers on one local network; mouse and keyboard.
Goal: let one computer send work to the other, see them, take one direction back.
Entry state: connected app on both computers, the local daemon built with the `pool` feature.
Automated: `apps/desktop/e2e/pool.spec.ts` (scripted daemon).

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> Phone, servers and API, heading "Machine pool" | "No paired computers."; Worker mode off |
| 2 | Offer this computer | "Show pairing code" | One-time code, expiry, addresses, this computer's name and fingerprint |
| 3 | Use the code on the other computer | Type it in "Pairing code from the other computer", "Pair" | Both computers show both fingerprints; compare them |
| 4 | Pair back | Repeat 2 and 3 with the roles swapped | The computer is listed with both directions |
| 5 | Offer work | Switch "Worker mode" on, tick "Also on battery" if wanted | Header and tray say "Worker mode on"; any reason it takes no work is shown in words |
| 6 | Pause | "Pause" | Header and tray say "Worker mode paused" |
| 7 | Revoke one direction | "Stop taking work from it", confirm | Only that direction goes; the other stays |
| 8 | See what happened | "Audit" -> "Show entries", "Load more", "Export" | Pool events newest first, secrets by name only; a file the user picks |
| 9 | See the workers | Resources panel | Pool group with each worker's state, load and GPU |
| 10 | Send a read-only task | The agent delegates to a worker; read the preview | Files sent and left out, secrets unticked; "Send" sends, "Cancel" sends nothing |
| 11 | Approve its request | "Allow" on the request marked "on <computer>" | The worker's task goes on; the subagent has a machine chip |

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Daemon without the pool, or a remote daemon that refuses these calls | The reason; no controls |
| 2 | Code expires unused | "The code expired or was not used. Nothing was paired." |
| 1 | A computer this one sends to is off | "Unreachable: ..." with "Last seen" when known |
| 7 | The other computer is not connected | Note that its list still shows the pairing |

Accessibility: every control is reachable by keyboard and labelled; state changes are in status or alert regions.

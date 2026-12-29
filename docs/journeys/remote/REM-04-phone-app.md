# REM-04: The phone app

Persona: user who answers requests and follows sessions from a phone.
Goal: pair the app with a computer, allow a request, read a session, switch computers and unpair.
Entry state: the app installed and not paired; the computer's phone listener on (REM-02), or, with no listener, the computer and the phone signed in to Imperium Cloud and Away from home on.
Preconditions: F-DEV; a phone or emulator with the app; `imperium phone pair --qr` on the computer.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Pair | Scan the QR code, or paste the pairing link | The computer is listed and connected |
| 2 | Allow a request | Trigger a permission request on the computer (SES-04), then open Approvals | The request is shown; allowing it asks to unlock the phone (at most once in five minutes), then resolves it on the computer |
| 3 | Read a session | Sessions -> a session | Its transcript, read-only; links open in the system browser |
| 3c | Choose how much shows | Settings -> Session output: Summary, Normal (default), Thinking or Verbose | The transcript follows the choice, which the phone keeps; in Normal a run of commands is one line at least 44 px high, read by TalkBack as a button with its count and whether it is expanded |
| 3a | Drive an agent (pairing with `interact`) | In a plain session send a message, answer a question, Stop or Resume; Sessions -> New session, pick an environment and, when the computer offers one, a Profile (starts on Native) | Each asks to unlock the phone and then happens on the computer; a permission request reads "Waiting for permission on the computer"; without `interact`, or in a session that reaches further, there is no composer |
| 3b | Pat the pet (`pets.enabled` on) | Tap Pat on the card above the views | The pet of the shown computer is patted; offline the card holds still and Pat is disabled; a pairing that may not pat has no button |
| 4 | Switch computers | Pick another computer in the switcher | That computer's requests, sessions and activity |
| 5 | Notifications | Allow notifications when asked after the first pairing; trigger a request (SES-04), close the app | A notification names the computer and says a request is waiting; on Android it also arrives with the app closed, within about 15 minutes |
| 6 | Unpair | Settings -> unpair, confirm the dialog that names the computer | The computer leaves the list and its token is deleted |

Success criteria

- With the app lock on (the default), nothing that acts on a computer is sent before the phone is unlocked; turning the lock off in Settings asks to unlock.
- A request is answered only on the connection it came from; the page never shows a token.
- A notification never holds session text. With the Notifications switch (Settings) off nothing is posted; with either switch off the Android background check is cancelled.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Refused or expired code | Pairing refused with the reason; run `imperium phone pair --qr` again |
| 1 | A version 1 link or a typed code is pasted | Refused with a message to run `imperium phone pair --qr` |
| 1 | Camera not allowed or no code read | A reason is shown; pasting the link still works |
| 1 | Expired or withdrawn QR link | Pairing refused; run `imperium phone pair --qr` again |
| 1 | Link made with `--trust system` | Refused with a message |
| 3a | The computer refuses the picked profile | Its words are shown, nothing is created and the form keeps the pick |
| 3a | Older computer, or `profile.remote` accepts nothing | No Profile choice; New session works as before |
| 2 | Computer offline | "Not connected", not "Nothing to approve" |
| 5 | Notifications refused | The app works as before and posts nothing |
| 2 | No screen lock or biometric set up, app lock on | Nothing is sent; the message says to set one up (or turn the lock off, which also needs one) |
| 2 | Unlock cancelled or failed | Nothing is sent and the request stays |
| any | Phone revoked on the computer | Shown as not paired; pair again |
| any | Computer's certificate changed | "This computer's certificate changed: re-pair"; "Pair again" is the only action |

What changed

- 2026-12-23 LAND-547: journey created from PH/5. Not walked.
- 2026-12-27 PH/7: notification step added. Not walked.
- 2026-12-27 PH/8: app lock added. Not walked.
- 2026-12-27 PH/6: interact step added. Not walked.
- 2026-12-27 P9/P2: pet card added. Not walked. Screenshots (dark, light, reduced transparency) to be taken.
- 2026-12-28 PROFILE/REMOTE-UI: the new-session form offers the profiles the computer accepts (step 3a). Not walked.

## Away from home (relay)

1. Settings, "Away from home", "Sign in". The system browser opens Imperium's sign-in (never a view inside the app); the app gets this phone's own account key, kept in Keystore or Keychain. Not available on Android yet.
2. Pair a computer whose link carries a relay address. The phone tries the local network, then the relay. A link of a computer with no phone listener names only the relay: the computer is listed by its fingerprint, with "through Imperium Cloud" for its address. Signed out, the link is refused with a message to sign in; an app too old for the link says to update.
3. Away from the network, sessions and approvals work as on it. A refusal reads "the computer could not be reached through the relay", with no reason, and the local network keeps working.
4. "Sign out" deletes the account key and every computer's relay key and ticket. Pairings for the local network stay.

The hosted relay has no domain yet, so only the local network works for now.

- 2026-12-27 PT/4: pairing by link only; typed details removed. Not walked.
- 2026-12-27 A session handed to a paired server shows as one entry: "Runs on <name>", opening the server's copy to read and answer. Not walked.

## Persistent agents (Agents tab)

Entry: an agent on the computer with an open suggestion; a phone paired with `--qr --scopes read,approve,resume`.

| # | Intent | Action | Expected visible result |
|---|---|---|---|
| A1 | See agents | Open "Agents" | Each agent with environment, status, reason, warning and suggestions, as plain text |
| A2 | Pause | "Pause" (app lock on: unlock first) | Status turns to "Paused" |
| A3 | Resume | "Resume" | Unlock prompt, then the agent runs again; a phone without `resume` shows no such button |
| A4 | Suggestion | "Dismiss" or "Start" | The suggestion leaves the list |

- 2026-12-28 UX1/VIEW-3: step 3c: session output levels. Not walked.

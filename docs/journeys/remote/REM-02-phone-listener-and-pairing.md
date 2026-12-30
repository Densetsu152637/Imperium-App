# REM-02: Phone listener settings and pairing a phone

Persona: user who wants to approve and follow sessions from a phone on their own network or tailnet.
Goal: enable the phone listener safely, pair a phone with a one-time code, see paired devices, and revoke one.
Entry state: default (phone listener off: `phone.bind` unset); a phone or a second browser on the same network.
Preconditions: F-DEV; a terminal for `imperium phone` commands (pairing needs a local session on the computer; the app's browser-page code and `interact` come from `imperium phone` only).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open the pane | Settings -> "Self-hosting", open "Phone over your own network" (open already when one of the three is set) | Who needs these, then rows "Phone listener address" (`phone.bind`, e.g. 127.0.0.1:7681), "Allow the phone listener on the network" (`phone.allow_lan`) and "Phone address for pairing" (`phone.public_url`, text); no pair button, no device list (both are on "Devices") |
| 2 | Set the address | Type `127.0.0.1:7681`, Tab | Saved; warn notice "Restart imperium-core to apply daemon settings." with "Restart now" |
| 3 | Restart | "Restart now" | Daemon restarts; the app reconnects |
| 4 | Pair | Terminal: `imperium phone pair` | Prints an eight-digit code valid two minutes (and the TLS fingerprint when the network listener is on); the code is for the browser page only |
| 4b | Pair from the app | Settings, "Devices", button "Pair a phone" (off, with a link to Self-hosting, while neither `phone.bind` is set nor the devices are used away from home; only in a window attached to this computer's own daemon) | A panel with the QR code, the same link in a "Pairing link" field and how long it stays valid; the row says the phone may read and approve. The box "Let this phone resume agents and start their suggestions" is off; ticking it removes the code and makes one for read, approve and resume. An Imperium Core older than protocol 0.131 still running after an update makes no code, ticked or not: the panel says to restart it. The link goes after two minutes ("The code expired", "New code") and when the panel closes |
| 4a | Pair for away | With remote access on (`imperium phone away on`): `imperium phone pair --qr` | The QR link also carries the relay address, host and a pairing ticket; a phone pairs over the relay or the local network |
| 5 | On the phone | Open the phone page at `/`, enter the code | Phone shows approvals, activity and running sessions; a one-time code is spent |
| 6 | Approve from the phone | Trigger a permission request on the desktop (SES-04) | The phone shows Approve and Decline; answering resolves it on the desktop too |
| 7 | List and revoke | `imperium phone devices`, `imperium phone revoke <id>` | The device disappears; a connected phone is cut off at once, and its token can no longer connect |
| 8 | Network listener | Turn on "Allow the phone listener on the network" and use a non-loopback address | Restart; the listener serves HTTPS/WSS with a self-signed certificate; pairing prints the fingerprint to compare on the phone |
| 9 | Refuse risky values | Set a non-loopback `phone.bind` with the network switch off | Save refuses with the daemon message (loopback only unless allowed) |

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `phone.bind` | Phone listener address | text | Address and port to serve paired phones on, such as 127.0.0.1:7681; empty is off. Only loopback addresses are accepted unless the next setting allows more: reach it from a phone through an encrypting proxy such as tailscale serve. | user only |
| `phone.allow_lan` | Allow the phone listener on the network | toggle | Lets the phone address be one that other computers can reach, and makes the listener serve HTTPS with a self-signed certificate. Risky on a shared network: the phone must accept the certificate warning, so compare the fingerprint imperium phone pair prints before you do. | user only |
| `phone.public_url` | Phone address for pairing | text | The address phones reach this computer at, such as wss://my-pc.example.ts.net; imperium phone pair --qr puts it in the QR code. Empty uses the phone listener's own address. | user only |

Success criteria

- A paired phone can approve and decline but not read files or run terminals (scoped); revocation is immediate; after daemon restart paired devices persist.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 4 | Code expired / wrong 5 times | Pairing refused; run `imperium phone pair` again |
| 4b | Invalid saved phone address, even with away access on | No code. Follow the message to Settings > Self-hosting > Phone over your own network. Clear "Phone address for pairing" or correct it, then retry on Devices |
| 4b | Listener off, no TLS, or no address a phone can reach | No code; the panel names the setting to change: `phone.bind`, `phone.allow_lan` or `phone.public_url` |
| 4b | Window attached to another daemon or a server | No panel: the row gives the `imperium phone pair` command |
| 4 | `--remote` over SSH | Refused: pairing needs a local session |
| 4 | `--qr` with a listener that does not serve TLS | Refused, with the `--trust system` hint |
| 5 | Host header is a name not an IP | Error 421 from the listener |
| 8 | Certificate regenerated (`--new-certificate`) | All paired phones must re-pair |
| 2 | Setting made from the browser preview | Fails (user-only; S-01) |
| 1 | Daemon not connected | "Connect to imperium-core to change these settings." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-3 | Settings row protocol (README SRP) | as SRP | as SRP | as SRP |
| 5 | The phone page is a separate client; its own a11y is out of this desktop walk (record a pointer) | n/a | n/a | n/a |

Variants

- 560px for the Settings page; light/dark.
- At step 4b, try 320 px with forced colours. The QR modules stay black on white. Both the code and the pairing link field fit within the window, and the expiry is announced.

What changed

- 2026-12-29 UX1: added a narrow forced-colour check and the invalid address recovery steps for step 4b. Not yet walked.

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Gap G-3 recorded (no pairing or device list in the desktop UI).
- 2026-12-22 CLOSE-1: step 1, the settings table and a branch cover `phone.public_url` and `phone pair --qr`. Not walked.
- 2026-12-23 LAND-547: step 7, revoking cuts off a connected phone. Not walked.
- 2026-12-27 relay-R3/LINK: step 4a, the pairing link carries the relay while remote access is on. Not walked: no relay host is named yet and the phone app does not use the relay.

## Away from home (desktop)

1. Settings, "Devices": this computer (name, fingerprint, reachable or not), then "Use my devices away from home". Signed out, "Sign in" opens the account dialog in place and the page says a phone on the same network can also be set up under Self-hosting. While this build names no relay, the page says "Imperium Cloud is not open yet", "Sign in" and the switch are off and nothing is sent.
2. Turning the switch on shows what the relay sees and the residual risk; nothing changes until it is accepted.
3. While on, the title bar shows the account email and this computer's fingerprint. Nothing hides it.
4. "Pair a phone" then works with no other setting: the link names only the relay when no phone listener is set. Paired phones are listed with their scopes; "Revoke" asks first and focus goes to the next phone. Turning the switch off closes the relay link.

- 2026-12-27 PT/4: the code pairs the browser page only; the app needs `--qr`. Not walked.
- 2026-12-28 PERSIST-32: step 4b, pairing from the app with the resume box, closes gap G-3's pairing part (the paired-device list was already there). Walk it with a real or emulated phone, once with and once without the box: not walked.
- 2026-12-27 A server's operator pairs from the server's shell: `imperium server phone-pair` (also `phone-list`, `phone-unpair`), after `phone.bind` is set in the server's configuration file. Not walked.

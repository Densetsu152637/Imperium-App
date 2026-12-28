# 15 — Mobile app and remote sessions

For the desktop app's pinned TLS and SSH profiles, see [Desktop server connections](07-desktop-ui.md#desktop-server-connections).

A phone app lets users follow and drive sessions running on their own computers. The computer
does all the work; the phone is a client of its daemon, like the desktop app.

**Implemented (phase 11, first stage):** with `phone.bind` set (for example `127.0.0.1:7681`),
the daemon serves phones on a second listener, separate from the local desktop listener: the
phone web app at `/` (a mobile page that pairs, then shows approvals with Approve and Decline,
live schedule and auto-fix activity, and running sessions), `POST /pair`, and a WebSocket at
`/rpc`. `imperium phone pair` (`phone.pair`) shows a one-time eight-digit code that expires
after two minutes and replaces any earlier one; the phone exchanges it for a random device
token, of which only the SHA-256 is stored in `<data>/devices.json` with the device's name and
scopes. Five wrong codes in total, from anywhere, withdraw the code, so it cannot be guessed by
trying them all; a new one comes from `imperium phone pair`. Anyone who can reach `/pair` can
spend those five tries and so stop a pairing in progress: any device on the tailnet (behind
`tailscale serve`), any process on this computer, and a web page using DNS rebinding, except that
the `Host` check below turns such a page away before its tries count. That costs availability only (the user makes a new code); it
never pairs the attacker. `/pair` and `/rpc` answer only to a `Host` that is an IP address,
`localhost` or a `*.ts.net` name, so a page that rebinds its own domain to the listener gets
error 421. Paired connections are limited to their scopes (`read`: listing sessions,
schedules, approvals, and projects, following sessions, the pet; `approve`: answering approvals
and patting the pet); anything else is refused with error `-32005`. `imperium phone devices`
and `imperium phone revoke <id>` list and unpair phones; a revoked phone's open connections end and its token cannot reconnect.
`phone.pair`, `phone.devices` and `phone.revoke`, and `config.set` of a `phone.…` setting, are
answered only to a process of the user's own on the local socket (the `imperium` command run
from the user's own terminal; never an agent's command, a hook, an MCP server, a loopback TCP
client, a client forwarded over SSH, a paired phone, or anyone on a server), with `-32005`
otherwise: a pairing code is a way into the machine. Pairing therefore needs a local session
on the computer itself: `imperium --remote <host> phone pair` over SSH is refused. A connection
that subscribes to a session again gets its history again but no second stream of its events.

**TLS for network binds.** Without `phone.allow_lan` the listener speaks plain HTTP and
WebSocket, so `phone.bind` accepts only a loopback address (`127.0.0.1`, `::1`, `localhost`); a
refused address leaves the daemon running without the listener and says why in its log. Reach a
loopback listener from the phone through something that encrypts, such as
`tailscale serve --bg http://127.0.0.1:7681` (HTTPS with a certificate the phone trusts, on your
tailnet only) or an SSH tunnel.

With `phone.allow_lan = true` the listener serves HTTPS and WSS only (TLS 1.3, HTTP/1.1), and a
plain-HTTP request or a client that offers only TLS 1.2 is never answered. A client that completes the handshake and then
goes silent, or idles between requests, is dropped after ten seconds, and a connection that has
not upgraded to WebSocket is closed after five minutes. Its certificate is self-signed (ECDSA
P-256, valid for a year, covering `localhost`, the loopback addresses, the bound address and this
computer's host name) and is kept in `phone-tls/` under the daemon's data folder. The key is
readable by the user only: mode 0600 on Unix, and on Windows a protected access list (nothing
inherited) with one entry for the current user.

A phone client pins the listener's key, not the certificate: `phone.pair` returns
`spki_sha256`, the SHA-256 of the certificate's SubjectPublicKeyInfo (lowercase hex), and
`imperium phone pair` prints it. The certificate is made again when it is ten months old, when
this computer's host name or the bind address changes (the daemon's log says so), or when its file
does not load, each time with the key it already has, so the hash stays the same and paired phones
keep connecting; a browser that accepted the old certificate's warning asks again. Only
`imperium phone pair --new-certificate` (`phone.pair` with `new_certificate`) makes a new key (and
so does a key file that no longer loads): every paired phone must then pair again. A self-signed
certificate cannot be checked against an authority, so `imperium phone pair` also prints its
SHA-256 fingerprint (`phone.pair`'s `fingerprint`) next to the code: on the phone, open the
certificate details from the browser's warning, compare the fingerprint, and accept only if they
match. A different fingerprint means something else is answering.

**Which clients pair how.** The native app pairs only by Noise keys, from the version 2 link of
`imperium phone pair --qr` (below). The numeric code is for the browser page, which is served over
loopback (or an encrypting proxy to it) and over `phone.allow_lan` TLS only, never through the
relay. `POST /pair` answers 403 unless its `Origin` names its `Host`, as a request from that page
does. This keeps native clients off the token path; it is not a security boundary, since a custom
client can send any `Origin`, and the daemon cannot tell whether a caller could have used Noise.
The one live code and the five-failure limit are what stop guessing. An app that was paired for a
token keeps working until it is revoked. The `imperium-phone-harness` test binary prints a version
2 link for a daemon in a temporary folder and queues one approval, for testing a phone client end
to end.

Whether Safari on iOS and Chrome on Android keep a WebSocket working after the certificate
exception is accepted has not yet been checked on a real device; this stays open. If Safari
refuses it, `tailscale serve` is the only supported path on iOS. If you bound the listener to a
Tailscale address with `phone.allow_lan` and relied on the tailnet alone, the listener now serves
HTTPS with this certificate there too, so the phone shows the warning once; for a certificate the
phone trusts, bind loopback and use `tailscale serve`. The pairing code and device token are no
longer visible on the wire, but anyone on the network can still try the code, so the withdrawal
after a few wrong tries stays. The native app uses the Noise channel described below instead.

The phone app's Agents tab lists the persistent agents with status, reason, warning and open
suggestions (`agents.status_list`: no role text, permissions or folder paths). `approve` adds
Pause and Dismiss. Resume and starting a suggestion need the `resume` scope, off by default,
given on the computer when pairing (`--qr --scopes read,approve,resume`); a phone cannot ask
for it. It gives no restore, fresh conversation, create, update or delete. With the app lock on,
these four actions wait for the phone to be unlocked.

`imperium phone pair --qr --scopes read,approve,interact` pairs a phone that may drive agents. The
default stays `read,approve`, and a device paired before keeps it. `interact` is paired by the QR
link only (no numeric code is made) and adds `session.send` (no attachments, budget confirmation or
reference expansion), `session.answer`, `session.control` with `stop` or `resume`, and
`session.create` with `environment_id` and optionally a `profile` this computer accepts
(`profile.remote`, listed for it by `harnesses.list`), never for an environment whose own permissions allow
more. A session that reaches further than a plain one stays read-only, and `interact` approves no
tool call. With the app lock on, each of these waits for the phone to be unlocked.

`interact` also lets the phone ask a session's knowledge agents (`session.agent_ask`), under the same
reaches-further refusal. The app waits up to two minutes on a short connection of its own, so approvals
keep arriving, and the app lock holds the call until the user has authenticated.

`imperium phone pair --qr` shows a QR code for the phone app, with the address, the key to pin and a
one-time secret. `--url` gives another address; `phone.public_url` saves one. Behind `tailscale serve`,
add `--trust system`: the phone then checks the publicly trusted certificate instead of pinning a key.
This works only for `*.ts.net` addresses.
The desktop app shows the same link under Settings, Away from home, "Pair a phone", for read and
approve, with a box that adds `resume`; `interact`, `--url`, system trust and a new certificate stay in the
CLI.

**The phone app** (`apps/phone`, Tauri 2) pairs from that link, with one or
more computers. Its native side owns the connections, over TLS 1.3 pinned to the paired key
(`PinnedTls`), and keeps each device token in the Android Keystore or the iOS Keychain, on that
device only; the page never sees a token and its content security policy allows no network origin.
It shows requests to allow or deny, sessions to read, and schedule, auto-fix and pull request
activity. Revoking a phone closes its open connections; the app then shows that computer as not
paired and deletes its token. When a computer's key changed, the app asks to pair again and never
accepts the new key by itself. Links made with `--trust system` are not supported by the app yet.

Not yet: mDNS, a relay that can actually be reached (see [Connectivity](#connectivity)),
push notifications,
replying to sessions from the phone, and per-device scope editing.

**Phone notifications.** The app posts a local notification, holding the computer's name and the
kind of event only, for a waiting approval, a failed scheduled task, a budget alert and a session
that stopped working. While it is open it hears these over its links and looks every 30 seconds.
On Android a periodic job, every 15 minutes and kept across restarts, also checks for waiting
approvals with the app closed; it lists them and never answers. Two switches in Settings turn
notifications and that check off. iOS notifies only while the app is open.

**App lock.** On by default. Before the app answers an approval or a question, sends to a session,
starts or controls one, or asks an agent, its native side asks for the phone's fingerprint, face or
screen lock (`apps/phone/src-tauri/src/lock.rs`); the gate is in the command layer, so the page
cannot skip it. One success counts for five minutes, and ends sooner with a clock set backwards or
a restart. With no screen lock or biometric set up, or a cancelled prompt, nothing is sent.
Turning the lock off in Settings asks too. The end-to-end test build, debug only, always passes.

## The app pairs by keys

The link of `imperium phone pair --qr` is version 2: the address of `/noise`, the certificate key to
pin, the computer's Noise public key and a one-time secret that lives 120 seconds. The app scans or
pastes it and runs `IKpsk1` inside the TLS WebSocket; the computer records the phone's public key in
`devices.json` once the first message decrypts, and the secret works once. Five failed tries
withdraw it. Later connections run `IK`, and no token is sent. Frames are at most 65535 bytes; a
reply may be up to 16 MiB, a request up to 4 MiB. An unknown or revoked key closes with 4401. The
computer's private key is the secret `imperium.remote.noise`. The app refuses older (version 1) links and typed codes and says to run `imperium phone pair --qr`.
The browser page and phones paired before keep using a token.

## Scope

- List paired computers, their projects, and sessions; see live status and telemetry.
- Read and reply to sessions, start new sessions from a project, stop or steer agents.
- Approve or deny queued permission requests from [project agents](14-projects-and-automation.md#project-agent).
- Receive notifications: session finished, approval needed, schedule failed, budget reached.
- View artefacts (files, diffs, images, audio). Not in scope: running models on the phone, or
  editing large codebases on the phone. The desktop's Files and Terminal panels are not offered to
  a phone: a paired phone cannot read a session's folders through `files.*` or use a terminal.

## Pairing

Planned, not implemented: pairing from the desktop app with scoped permissions chosen there. Today
a computer is paired with `imperium phone pair`, per computer. The planned desktop flow:

1. In the desktop app, *Settings → Devices → Pair phone* shows a QR code containing the
   computer's public key, a one-time pairing secret, and reachable addresses.
2. The phone scans it, generates its own key pair, and completes a mutually authenticated key
   exchange (Noise `XX` pattern or equivalent).
3. The computer stores the phone's public key; the phone stores the computer's. Either side
   can revoke the pairing. Each paired device gets scoped permissions (read-only, interact,
   approve).

## Connectivity

A phone paired by keys runs a Noise session with the daemon, end to end, on the local network and
through the relay; a phone paired by a code relies on TLS or a private overlay.

| Path                    | When                                            | Notes                                  |
| ----------------------- | ----------------------------------------------- | -------------------------------------- |
| Direct (LAN)            | Same network                                    | Discovered via mDNS                    |
| Private overlay network | Tailscale, ZeroTier, WireGuard already in use   | Recommended for away-from-home use     |
| Relay                   | Neither of the above                            | The hosted relay, optional and bound to your Imperium account; off until you turn it on. Not yet available |

The hosted relay sees your account, which computer and phone connect, when and how much, and only
ciphertext of what they say. It is not yet available: no relay host is named yet. There is no relay
to run yourself; the local network and a private overlay need no relay at all.

The relay's wire protocol and the end-to-end channel (`Noise_IKpsk1_25519_ChaChaPoly_BLAKE2s`
to pair, `Noise_IK_25519_ChaChaPoly_BLAKE2s` after) exist as the `imperium-remote-proto` crate,
with a fake relay for tests; the daemon and the phone app use them ([below](#remote-access-through-the-relay)). The same
channel serves the LAN and overlay paths, where a QR with no relay fields pairs with no relay
address at all. The
format, limits and test vectors are in `crates/imperium-remote-proto/README.md`.

The daemon's remote listener is off until the first phone is paired and only accepts paired
keys. (Today it is off until `phone.bind` is set, and accepts paired device tokens.)

## Machine pool (not in release builds yet)

With the `pool` build feature, two of your own computers on the same local network can be paired.
On the computer that will take work run `imperium pool pair`: it shows a code that works once, for
five minutes, and waits. On the computer that will send work run `imperium pool pair <code>` (`-`
reads the code from standard input). A pairing goes one way; for the other direction pair again
the other way round. `imperium pool peers` lists the paired computers and `imperium pool revoke
<id>` takes a pairing back (`--right serves` or `--right uses` for one direction). The only work
sent between them so far is a [model call](#pool-model-calls).

The computer that sends work keeps a channel open to each one it was paired with. Each side says
every ten seconds that it is there. `imperium pool status` (`pool.status`) lists the computers this
one sends work to:

- *connected*, with the round trip and what the other computer reports: its hardware, the models it
  has loaded, its load, and whether it takes work now or why not;
- *connecting*, before it was reached since the daemon started or its channel ended;
- *lost*, when it missed three beats, or its channel ended and it could not be reached again. It is
  still tried, after 1 second at first and then less often, down to once a minute.

It is reached at the addresses its code held and those it reported since, the newest first, always
under the keys pinned at pairing; an address off the local network is ignored. Reported addresses
are used at once and written to disk at most once every ten seconds. The daemon opens
these connections by itself when it starts, and only to computers you paired as ones to send work
to. The one that takes work can only report and reply: a call it tries to make ends the channel
unanswered.

A computer with worker mode on accepts that later connection, and says on each channel where it
listens. It sends a report on connect and whenever it changes: hardware, offered and loaded models,
free GPU memory, load and availability.

**Worker mode** is whether a computer answers the paired ones that may send it work. It is off until
its user runs `imperium pool worker on`, and `off` closes the listener and its connections. `pause`
takes no work until `resume` but keeps the connections, and `status` shows which holds. It lasts
while Imperium runs and comes back when the daemon starts again; a daemon that a command started
ends, and worker mode with it, when nothing uses it.

A computer that is on takes no work, and says why, while it is paused (`paused`), while one of the
user's own sessions has a turn running or the machine is under load (`busy`), and on battery
(`on_battery`) unless it was turned on with `--on-battery`. Only Linux can tell whether it runs on
battery so far; elsewhere the reason is `power_unknown` until `--on-battery` is given.

The waiting computer listens on a free port on every network interface, or on `--listen
<address>`; its firewall must let the other one in. Both the code's addresses and the other
computer must be on a private, link-local or loopback address. The connection is TLS 1.3 to the
remote listener's pinned key with a Noise session inside it. Each computer keeps its key in the
secret store as `imperium.remote.noise`, the paired computers in `<data>/pool/peers.json`, and a
log of pairings, refusals, revocations, channels and worker mode in `<data>/pool/audit.jsonl`.

In worker mode the computer listens on the address given with `--listen`, or on every network
interface and a free port, and keeps that port. The listener has the same admission bounds as the
[remote TLS listener](02-architecture.md#remote-tls-listener). A computer that connects says who it is
in the first message of a `Noise_IK` handshake; one that is not paired, or is paired only the other
way round, is closed without an answer, and one that says nothing is closed after 10 seconds, or at
once when worker mode is turned off or moves to another address. The
user's choice is in `<data>/pool/worker.json`, and the secret store holds that file's digest
(`imperium.pool.worker`): an edited or older file turns nothing on, and no setting in `config.toml`
does either.

Over the channel a paired computer may call `pool.hello` (name, version, processor cores, memory,
load and `unavailable`, the reason it takes no work), `pool.heartbeat` and `pool.status_subscribe`
(then `pool.status` when that changes). `pool.infer` and `pool.session_start`, which will bring work,
answer `-32014` with the reason while it takes none, and otherwise that this version takes none yet.
Every other method answers `-32005`; none reaches the daemon's own dispatcher.

### Pool model calls

A model spec `pool/<worker>/<model>` (the worker's name or id) has a paired worker run the model
call. The tools the reply asks for run on the sending computer under its own permissions. Nothing is
sent to a worker unless such a spec is named. The session shows a notice before the first call to
each worker (remembered in `<data>/pool/notices.json`).

- The request goes as pieces of at most 256 KiB, so beats keep passing; one over 32 MiB is refused
  with a reason and the channel stays up.
- The worker offers its downloaded local models that `pool.worker.models` allows (empty allows
  all), runs at most `pool.worker.max_concurrent` pool calls at once at background priority, and
  stops a call when the channel ends or nothing was heard for `pool.worker.lease_s`.
- If the worker is lost or not connected, the same local model on this computer, or else the local
  default, answers. Without one the call fails.
- A conversation confined to local models uses a worker only with `pool.counts_as_local = "lan"`.
- A build without the `pool` feature answers such a spec with "not available in this build".

`pool.pair_begin`, `pool.pair_accept`, `pool.peers`, `pool.status`, `pool.revoke`,
`pool.worker.enable`, `pool.worker.pause` and `pool.worker.status` are the user's own calls: any other caller gets
`-32005`, and so does everyone on a server. A build without the `pool` feature answers every
`pool.*` call with "not available in this build" and has no pool listener.

In a build with the `pool-relay` feature too (not a release build), two computers that are not on
one network can pair and work through the relay once both users turned that on:
`imperium pool relay on` (`pool.relay.set`; `off` and `status` likewise, and these are the user's
own calls). It is off until then. The switch is kept in the signed `<data>/remote/state.json`, so
no setting, environment variable or edited file turns it on. It needs a relay host and a signed-in
Imperium Cloud account; the computer that takes work also needs `imperium phone away on`. The relay
carries encrypted channel frames and keeps which computers connect, when and how much. A pair moves
to the local network when the two see each other there, and `off` ends relayed channels at once.
When the month's relay limit is used up, `imperium pool status` says so; the local network still
works.

### When a worker takes work

By default (`pool.worker.when = "idle_or_away"`) a worker takes work only while none of its
user's sessions runs a turn, the machine is not under load, and there was no keyboard or mouse
input for `pool.worker.idle_s`; `away` waits `away_s` instead and `always` ignores input. A call
that is running stops within a few seconds when the user comes back, the computer goes on battery
(without `pool.worker.on_battery`) or another program takes the GPU, the model is unloaded if
nothing else uses it, and the sender runs the call on its own model.

- **Input.** Windows reads the time of the last input, macOS `ioreg` (`HIDIdleTime`), Linux
  `xprintidle` (X11). A Linux computer with no graphical session counts as having nobody at it. A
  session whose idle time cannot be read (Wayland, no `xprintidle`) counts as its user being
  present, and `imperium pool status` says so.
- **GPU.** With `pool.worker.gpu = "pause"`: a program other than Imperium's own above 30 % GPU
  utilisation in two samples, or above 10 % while holding more than 1 GiB, as `nvidia-smi pmon`
  reports. Where that cannot be read (macOS, AMD, Intel, a driver that gives no figures), the GPU
  counts as free.
- **Power.** Windows, macOS (`pmset`) and Linux (`/sys/class/power_supply`) say mains or battery.
- **Review of what these use.** No package was added: two features of the already pinned
  `windows-sys` (MIT or Apache-2.0), wrapped in one module of `imperium-limits`, and tools of the
  operating system run without a shell. Nothing is hooked or recorded and nothing is sent anywhere.
  `pool.worker.hours` is not enforced yet.

### Placing subagents on workers

A subagent's **local** model calls can run on a worker; its tools run here under this session's
permissions. `spawn_agent`'s `machine` argument, or `machine:` in one of your own agent files
(not a repository's or a plugin's), names the worker, and `here` keeps it on this computer. With
`pool.dispatch.auto` (off by default) read-only subagents move without being asked: a worker that
already has the model loaded wins, then the one with the most free GPU memory. A worker that is
busy, in use, not connected, not one you may send work to, or does not offer the model is never
chosen, and the subagent runs here with the reason shown. Hosted models and labelled conversations
never move, a task confined to local models moves only with `pool.counts_as_local = "lan"`, and
`pool.dispatch.writers = "never"` keeps writing subagents here.

## Notifications

Push notifications need a relay to Apple/Google push services; payloads carry only an opaque ID,
and the phone fetches details over the encrypted channel. Without push, the app shows
notifications while open or via periodic background fetch where the OS allows.

## Technology

- **Tauri 2 mobile** (iOS and Android) reusing `@imperium/client` and `@imperium/ui` and the generated protocol
  types, with a phone-specific layout. A spike confirmed it on an Android emulator and an iOS
  simulator (see [decisions](13-decisions.md), D35).
- Distribution: Android via GitHub Releases (APK) and Google Play; iOS via TestFlight, then the
  App Store. Both stores need developer accounts and signing keys held as CI secrets.

## Machine pool: writer tasks and granted secrets (worker side)

A writer task needs a git snapshot. Its commands may change the task's folder; each runs in its
own sandbox or container, so no process lives on between calls (the `commit` events record
`background_processes: false`). After each command a POSIX shell walk runs in a sibling with the
folder read-only, and what it reports becomes a commit under `refs/pool/<task>/`, made with git in
pool mode. Files the wire commit's `.gitignore` files ignore stay out, tracked files stay in, a
link is recorded and never followed, and a FIFO, socket or device file, an unusual name or an
unfinished walk (`pool.worker.walk_timeout_s`) moves no ref. A changed file of about 8 MiB or a
bundle over 16 MiB is refused. The image needs `sh`, `find`, `sha1sum`, `head`, `wc` and
`readlink`.

Granted secrets are environment variables of the task's commands. On Linux they are set in the
sandbox launcher's environment and in a container with `-e NAME`, never on a command line; the
container runtime may keep them in its own metadata until the container is removed. Their values
are replaced by `[redacted]` in events and commits, but a command can still write them into the
task's folder, which is deleted with the task, or transform them in ways redaction cannot see.
`imperium.*`, `IMPERIUM_*`, the sandbox's own variables and names that change how the sandbox or
container client starts (`LD_*`, `DOCKER_*`, `*_PROXY` and similar) are refused. When the lease
runs out the values are overwritten, and the task waits for a re-attach that sends them again.

A returned bundle is imported only when it has the one ref `refs/pool/<task>/head`, builds on the
wire commit that was sent and passes the wire snapshot replay (docs/24). Changes to
`.gitattributes`, `.lfsconfig` or `.gitmodules` are held for the user. No branch or work tree
changes.

## Remote access through the relay

`imperium phone away on|off|status` turns remote access on or off, or says which it is. It is
off by default. Only a command of your own on this computer may call `remote.enable`,
`remote.disable` or `remote.status`: agents, mods, loopback token holders and paired phones are
refused, and a server refuses them too. The state is `<data>/remote/state.json`, signed with a
key in the keychain; a missing, unreadable or badly signed file means off, and no setting or
environment variable turns it on. This build names no relay host yet, so enabling fails with
"Imperium Cloud is not open yet", and `remote.status` carries no `relay` (it carries one, on or
off, in a build that names a relay).

While it is on and this computer is signed in to Imperium Cloud, the daemon keeps one outbound
`wss` connection to the relay (TLS 1.3, checked as the system checks certificates). It sends the
Cloud device key only as that request's bearer token, registers with its relay key, and runs one
Noise session per phone the relay forwards, with the same scopes and method limits as on the
local network. The relay sees ciphertext only and admits nobody by itself. Turning remote access
off or signing out closes the connection and every session on it. It serves at most 16 phones.

`imperium phone pair --qr` and the desktop app then add the daemon's relay address, the relay
host and a short-lived pairing ticket to the link. The phone listener is not needed: without one a
phone can use (`phone.bind` empty, or a listener only this computer or a proxy reaches) the link is
of version 3 and names only the relay, and no port is open on the computer. It holds the computer's
Noise key, which the phone pins, the one-time secret, the relay part and the expiry, and no address.
The phone names such a computer by the relay address, the fingerprint the computer shows as its own.
An app that does not know version 3 says to update. With a listener, the link holds both ways and
the phone tries the local network first.

What a link could lose, and why it does not: a stolen ticket or link pairs at most once, within two
minutes, and the computer then lists the phone, to be revoked. A swapped relay address or relay key
does not fit the proof derived from the secret, so the relay or the computer refuses, and the phone
dials only the built-in relay host. A replayed pairing message finds its ticket and secret used. A phone that names its relay key
while pairing gets a ticket that lasts 30 days; when fewer than 7 days are left the daemon sends
a new one in a `relay.ticket` notice over the channel. A phone that was paired without a relay
key pairs again to use the relay. `imperium phone revoke` ends the phone's sessions and tells
the relay to refuse its tickets, at once or at the next connection. Your own clients get a
`phone.paired` notice when a phone pairs over the channel.

## Pool connects through the relay (wire format)

A paired computer connects on `/v1/computer`, never on the phone endpoint. Its pool ticket is
signed by the target daemon and names the connecting computer, so it opens one direction only. A
pool pairing ticket admits one pairing connection. When the month's pool cap is used up the relay
answers a typed "pool capped" refusal. Phone messages and vectors are unchanged.

### The pool through the relay (cargo feature `pool-relay`, off)

Two computers paired while both had the relay switch on reach each other through the relay when the
local network does not. The switch is off after every start, and no RPC, setting or `config.toml`
line turns it on yet, so in this state nothing opens a relay connection for the pool; a release
build does not contain the path at all. The computer that takes work also needs remote access on
(`remote.enable`), whose one relay link it shares.

The pairing code then also holds the daemon's relay address and a single-use pool pairing ticket.
The relay carries Noise frames only, and addresses travel inside them: as soon as the two see each
other on a local network the channel moves there and the relayed one is closed. A dropped relay
link ends the channel like a dropped local one. The ticket for later connections is issued at
pairing and lasts 30 days; after that pair again. A worker reached over the relay never counts as
this machine for a conversation confined to local models, whatever `pool.counts_as_local` says.

When the month's relay bytes for the pool are used up, the daemon logs it and records it in the
pool's audit log, and pooling on the local network goes on. `pool.status` has no field for it yet.

### The phone's relay path

`imperium-remote-client` implements the phone link's transport through the hosted relay, so the phone's handshake, resume and reconnection are the same as on the local network. The local network is tried first. The phone signs in with PKCE in the system browser, keeps the account key, a relay key per computer and its ticket in Keystore or Keychain, and sends the account key only to the built-in relay host. Every relay failure can be retried: the relay cannot unpair a phone.

### Push through the relay

While remote access is on, a waiting approval sends a push request for each paired phone that has
registered a push handle. The phone gets its push key in a `relay.push_key` message on the
end-to-end channel and answers with `relay.push_handle` `{handle, titles}`; a `null` handle removes
it. Without `titles: true` the request carries no title. With it, the first line of the approval's
summary is sealed (XChaCha20-Poly1305, associated data `imperium-push/v1 || handle || counter`,
at most 256 bytes), which `imperium_remote_client::open_push` opens, refusing forged and replayed
blobs. On the phone, a bound relay session registers the platform push token and answers the
computer; key, handle and last counter of each computer are kept in the credential store and go
with sign-out and with forgetting the computer. The app has no platform push code yet, so it has
no token and registers nothing: the iOS notification extension and the FCM service need store setup.

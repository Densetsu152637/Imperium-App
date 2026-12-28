# 02 — Architecture

## Process model

```text
 ┌──────────────┐   ┌──────────────┐   ┌──────────────────┐
 │ Desktop app  │   │  imperium    │   │ Scripts / mods / │
 │ (Tauri+React)│   │  (CLI/TUI)   │   │ other clients    │
 └──────┬───────┘   └──────┬───────┘   └────────┬─────────┘
        │  JSON-RPC 2.0 over WebSocket (local) or SSH-forwarded socket
        └──────────────────┼────────────────────┘
                    ┌──────┴───────┐
                    │ imperium-core│  sessions · agent engine · scheduler · telemetry
                    └──┬───┬───┬───┘
        ┌──────────────┘   │   └───────────────┐
 ┌──────┴──────┐  ┌────────┴───────┐  ┌────────┴────────┐
 │ Model       │  │ Tool hosts     │  │ Sidecars        │
 │ runtimes    │  │ (fs, exec, web,│  │ (media: Python, │
 │ llama-server│  │  browser, MCP) │  │  ComfyUI)       │
 │ vLLM, HTTP  │  └────────────────┘  └─────────────────┘
 └─────────────┘
```

- **`imperium-core`** is the only process that holds state. It owns sessions, the agent engine,
  the model scheduler, tool execution, policy resolution, configuration, and telemetry.
- **Clients** are stateless views. The desktop app and the `imperium` command each attach to the
  running daemon, start one when none runs, and hold a lease on it while they run, so the daemon
  lives as long as anything uses it ([shared daemon lifetime](#shared-daemon-lifetime-implemented)).
  `imperium run --headless` runs one task through the agent loop with no daemon at all, for
  evaluations ([03](03-agent-engine.md#running-evals-through-the-harness-implemented)).
- **Remote hosts** run their own `imperium-core`. The desktop connects through an SSH tunnel to the
  remote daemon's Unix socket, so remote sessions use the remote machine's files, models, and
  GPUs with no special-case code paths (see [isolation](05-tools-and-isolation.md#ssh-hosts)).
- **Model runtimes and sidecars** are child processes supervised by the daemon (restart policy,
  health checks, log capture, memory accounting).

### Shared daemon lifetime (implemented)

One daemon runs per user, and its lifetime is a reference count: a daemon a client started for
itself exits once **no client holds a lease and no work keeps it up**. A daemon started on its
own (`imperium-core` run by hand, `imperium daemon start`, `imperium daemon autostart`, a
service) is **persistent** and never exits for want of clients.

- **Starting.** Every client that needs the daemon (the desktop app, every `imperium` command
  that talks to it, `imperium mcp-serve`) reads `<data>/daemon.json` and connects. When no daemon
  answers (no file, a stale file left by a crash, a refused connection, or one that is exiting),
  it starts `imperium-core --exit-when-idle` and waits up to 20 seconds for it to listen. The
  CLI uses the `imperium-core` beside the `imperium` executable, then the `PATH`; the app uses
  the bundled one. The daemon is started detached from the caller's console and process group
  (`CREATE_NO_WINDOW` and a new process group on Windows, which gives the daemon a hidden console its children share instead of each opening a window; a new process group on Unix), so
  closing the terminal or pressing Ctrl+C does not end it. The daemon writes
  `<data>/imperium-core.log` itself, however it was started, as well as stderr (the app also keeps
  the stderr of a daemon it starts in its own log folder). `<data>/daemon.running` exists while it
  runs and is removed by a clean stop; if it is there at start, the log says `previous run did not
  stop cleanly`. A panic is logged with its location. Several clients may start one
  at the same moment: the single-instance lock on `<data>/daemon.lock` is the arbiter. The
  daemon takes it before it listens or writes `daemon.json`, so one wins and the others exit at
  once ("already running"); every client keeps polling `daemon.json` and attaches to the winner.
  A client whose daemon is still missing 3 seconds after it started one starts it again.
- **Leases.** `system.lease` (protocol 0.44) registers the caller as a user of the daemon for as
  long as that WebSocket stays open: the client sends its kind (`cli`, `desktop`, `tool`), a
  label (the subcommand, such as `imperium chat`, never its arguments) and its process id. The
  lease belongs to the connection, so a normal exit, a kill and a lost socket all end it. The
  process id covers what a socket cannot: a hung or crashed client can leave a connection open,
  so once a second the daemon checks that each lease's process is still in the process table
  (start times are not compared: on Linux they move when the clock is stepped, and a process
  that ended has closed its connection anyway); a lease whose process is gone is dropped. A
  command that the daemon's own agents run (`run_command`, background commands, hooks; they
  carry `IMPERIUM_SPAWNED_BY_DAEMON`) takes no lease and starts no daemon, since a lease would
  keep the daemon up for as long as the agent waits on it (`imperium mcp-serve` refuses to run
  as one of a session's own MCP servers, which carry `IMPERIUM_MCP_CHILD`). A client over an SSH forward sends no process id, since the id
  means nothing on the daemon's machine, and a lease is then only its connection. Each running
  `imperium` command holds one, so commands run in parallel each hold one; a daemon of an
  earlier protocol answers "method not found" and is simply used (it is persistent).
- **Work.** Some things the daemon does on its own keep it up with no client: a running turn (a
  session that is working, or paused for a quiet machine or a usage limit; one waiting only on a
  permission or a question is not counted, since with no client nothing can answer it and it is
  resumed from its journal when a daemon starts), an enabled schedule with a run to come or
  running, a persistent agent whose initiative is on (`suggest` or `act`), and GitHub
  responders (auto-fix with watched repositories, the pull requests sessions follow, and the review comments of pull requests whose auto-fix switch is on).
  long jobs the daemon runs on its own (a running model download, benchmark, llama.cpp runtime
  install or update, or a move of the working folders, so an exit never cuts them short), and,
  while the phone listener is on and a paired device may approve, a session or request waiting
  for an approval (the phone can answer it). `system.lifetime` lists them. The phone listener
  and the OpenAI-compatible API themselves are not work: a daemon that serves other devices is
  meant to be a persistent one (`imperium daemon autostart enable`, or **Keep running** in the
  desktop app).
- **Children.** What the daemon starts ends with it, however it dies. On Windows it puts itself
  in a kill-on-close job at start (jobs nest, so the jobs background commands make for
  themselves still work), and the installer's `taskkill` ends the whole tree. The job allows
  breakaway, and what the daemon launches for the user rather than for an agent (`workspaces.open`
  showing a folder or `Memory.md` in Explorer or an editor) starts with
  `CREATE_BREAKAWAY_FROM_JOB`, so it stays open when the daemon exits; model servers, MCP
  servers, the speech server, the browser and agents' commands stay in the job. Elsewhere a
  killed daemon cannot take its children down without unsafe code, so every `llama-server` or
  `vllm` it starts, and the local speech server (`whisper-server`), is written to
  `<data>/logs/children.txt` with its start time and name, and the next daemon ends what is
  still running under that id, start time and name before it loads anything.
- **Exiting.** When there is no lease and no work for the grace period (10 seconds, long enough
  that one command after another reuses the daemon; `--exit-when-idle=SECONDS` on the daemon,
  `IMPERIUM_DAEMON_IDLE_SECS` for the daemon an `imperium` command starts) the daemon exits
  through the path `system.shutdown` takes: background commands are stopped, the speech server
  stops, connections close, `daemon.json` is removed, and sessions resume from their journals the
  next time. The decision is made under the lock that grants leases: from then on `system.lease`
  answers `-32009` (daemon stopping), and a client that gets it waits for the old daemon to go
  and starts a new one, so no client is left attached to a daemon that is leaving.
- **Control.** `system.lifetime` returns the mode (`shared` or `persistent`), the grace period,
  the leases (id, kind, process id, label, how long held), the work, and how long the daemon has
  been idle and when it will exit; with `persistent` it chooses the mode while the daemon runs
  (a daemon that has decided to exit stays decided). `imperium daemon status` prints it. The
  desktop's **Keep running after Imperium closes** switch uses it. `system.shutdown`
  (`imperium daemon stop`, the app's Stop) still stops the daemon at once whatever holds it,
  and from the moment it is asked, `system.lease` answers `-32009` too.
- **Opting out.** `IMPERIUM_NO_DAEMON_SPAWN=1` makes `imperium` commands attach to a running
  daemon but never start one (for CI and tests); `imperium ping`, `imperium daemon stop` and
  `imperium daemon status` never start one either, since they ask about a daemon. A `--remote`
  command never starts anything locally: a remote host's daemon is started over SSH with
  `imperium daemon start` (by `imperium remote connect`), so it is persistent, and the command's
  lease on it carries no process id.
- **Signals.** On Unix SIGTERM (`docker stop`, a service manager) runs the same shutdown as
  Ctrl+C: background commands are stopped, connections close, and `daemon.json` and the local
  socket are removed. The handler is installed before the endpoint file is written, so a SIGTERM
  that arrives while the daemon starts waits for the shutdown path.

### Server mode (implemented)

`daemon.server` (default `false`) makes the daemon a server:
the server image sets it with `IMPERIUM_DAEMON__SERVER=true`, and environment variables are the
last configuration layer, so a `config.toml` on the data volume cannot unset it. It only ever
removes capabilities. The handshake reports it (`HandshakeResult.server`), so clients hide the
desktop-only controls, and each refused call answers `-32010` (`UNAVAILABLE_ON_SERVER`) with
`data: {feature}`, checked at the top of the method, before any peer is looked at or any
challenge is issued, so nothing is recorded:

| Refused on a server | `feature` |
| --- | --- |
| `plugins.approval_challenge`, `plugins.approve` | `plugin_approval` |
| `pull_requests.auto_merge_challenge`, `pull_requests.set_auto_merge` with `enabled: true` (turning it off works from any client) | `auto_merge_enable` |
| `session.erase` (the desktop app permanently deleting a session; archive it, or use `session.delete` from the command line) | `session_erase` |
| `session.delete` (the user's own process only now, see [14](14-projects-and-automation.md#archiving-sessions)) | `session_delete` |
| `mods.install` with `trusted` (an error whose message starts with `trust was not granted`, so the CLI installs the mod in its sandbox instead); `interactive` is dropped with a note | `terminal_grant` |
| `session.browser_control`, `session.browser_act` (the user's takeover of a session's browser, which off a server only the desktop app may make, [05](05-tools-and-isolation.md#the-browsers-debugger-pipe-and-profile-implemented)) | `browser_control` |
| `isolation.tier = "container"`: refused by configuration validation (the daemon does not start with it), by `config.set`, and at session start, where an environment's Docker runtime (an image, or a running container through `docker exec`) is refused too (no Docker socket on a server) | `container_tier` |

`imperium runtime vllm setup --docker` fails with a message on a server, and a server daemon whose
data folder records a Docker setup of vLLM starts `vllm` from `PATH` instead of a container.
Approvals recorded earlier (a data folder carried over from a desktop) are verified as on any
daemon and still count: the refusals apply to making approvals, not to reading them. The
remaining features of the server table (`secret_write`, `mcp_login`, `vllm_docker` as an error
code) are not built yet; their names are already in
`imperium_protocol::jsonrpc::server_features`.

Besides the per-method refusals, server mode is enforced where grants and approvals are decided:
the app-identity check (`app_identity::InstalledApp`, made from the daemon's state) and the grant
check (`peer::may_grant`, which takes the daemon's state) refuse everything on a server before any
peer is looked at, so every caller, present or future, inherits the refusal
([06](06-extensibility.md#who-may-grant-trust-and-approval-implemented)). A daemon cannot tell
from inside that it runs in a container (Docker, Podman, distrobox and toolbox mount a fresh
`/proc`, where its own `NSpid` line has one entry), so server mode, set by the image, is the rule.

The first-start plugin migration, which on a desktop records the plugins already installed with
a carried-over approval, records them **without** approval on a server, so a fresh data volume or
a deleted `plugin-migration.json` approves nothing. Until a Landlock tier keeps agents'
commands off `/var/lib/imperium`, the authority to approve on a server is write access to the data
volume: whoever can write `plugin-installs.json` or `skill-installs.json` there can mint a record
(the file tools refuse those writes, but an agent's command in tier 0 can make them).

## Protocol

- JSON-RPC 2.0 requests and responses, plus server-pushed **event streams**
  (`session.subscribe`, and the topic choice below).
- **Params are named (implemented):** a request's `params` must be a JSON object, or absent
  (`null` counts as absent; both mean `{}`). Positional params (a JSON array) and a bare value
  are refused with `-32602` ("invalid params for <method>: params must be an object ..."), for
  every method and the handshake, after the handshake and a paired device's scopes are checked
  and before any method's own gate or handler runs. JSON-RPC allows positional params, but serde
  reads an array as the params struct field by field, so a check that looked a field up by name
  in the raw params would find nothing there while the decoded call still ran. Gates decide on
  the decoded params. A duplicated key is read as its last value both in the raw JSON and in the
  decoded params, names are matched exactly (no aliases, no case folding), and unknown fields
  are ignored.
- **Transport (implemented):** a WebSocket at `ws://127.0.0.1:<port>/rpc`, text frames only.
  The port is `daemon.port` (default `0`: a free port chosen at each start). The upgrade must
  carry `Authorization: Bearer <token>`; anything else gets HTTP 401. The token is 32 random
  bytes generated at every launch. It is never bound to a public interface. Browser-based
  clients (the desktop webview), which cannot set headers, instead offer the subprotocols
  `imperium.v0` and `imperium.token.<token>`; the daemon selects `imperium.v0`.
- **Local socket (implemented, on by default):** with `daemon.socket` on (the default) the
  daemon also serves the same HTTP and WebSocket server, with the same `/rpc` path and the same
  token check, on a Unix domain socket or a Windows named pipe. A local connection is not
  trusted for being local: without the token the upgrade gets 401 there too. It is on by
  default because the `imperium` command needs it for evaluation runs (`imperium run
  --headless`, which the daemon refuses over loopback TCP, since a page in the app's window
  reaches the daemon there) and the desktop app for plugin approvals. If it cannot be opened the
  daemon logs a warning and serves loopback TCP alone. The address goes in `daemon.json` as
  `socket`.
  - Unix: `<data>/ipc/daemon.sock`. The `ipc` folder is created mode 0700 and the socket set to
    0600, so only the current user can open it, even in the instant between creating and
    changing the socket. At start a socket nobody answers on (left by a crash) is replaced; a
    socket another process still answers on, or a file that is not a socket, stops the start
    with an error rather than being removed. The socket is removed on a clean shutdown.
  - A chosen socket folder: `daemon.socket_dir` (user `config.toml` or environment only; the
    server image sets it to the folder bind-mounted from the host) moves the folder. The daemon
    then repairs nothing: an existing folder must be a real folder (not a symbolic link), owned
    by the daemon's user and mode 0700, or the start stops with a message naming what to fix; a
    missing one is created 0700. The folder is opened once without following a link and checked
    through that descriptor, and the path is compared with it again after the bind and after the
    endpoint file is written, so a folder swapped in between stops the start. On Windows the
    setting is ignored with a warning (a pipe has no folder). In that folder it also writes `endpoint.json` (mode 0600): the
    same endpoint as `daemon.json`, with `socket` naming `daemon.sock` relative to the folder,
    removed at shutdown. The daemon cannot see the host side, so the parent of the host folder
    must not be writable by other users (whoever can write it can swap the folder before it is
    mounted). `imperium server info` prints the folder in use from the configuration and this
    machine's files (it does not take `--remote`) and says whether the endpoint file is stale, and a desktop or plain SSH host keeps `<data>/ipc` unchanged.
  - Windows: a named pipe `\\.\pipe\imperium-core-<random>`, new at every start, created with
    a protected DACL that grants only the current user's SID, local clients only, and as the
    first instance of its name so another process cannot take the name before the daemon. The
    daemon always holds an instance (it creates the replacement before handing over a connected
    one, and keeps the old one if that fails), so the name is never vacant for another local
    user to take. A pipe name is not a secret and `daemon.json` can outlive the daemon, so a
    client that finds a pipe in it checks that the process serving the pipe is the `pid` in the
    same file (`GetNamedPipeServerProcessId`) before sending the token, and refuses otherwise.
    Pipes disappear with the process, so there is nothing stale to clean up.
  - Remote use: forward the socket with OpenSSH, for example `ssh -N -L
    /tmp/imperium.sock:<remote data>/ipc/daemon.sock host`, or let `imperium remote connect
    <host> --socket` do it (with `StreamLocalBindMask=0177`, so the local end is also mode
    0600). The remote token is in the host's `daemon.json`; the forwarded endpoint file the
    command writes holds it. `-R` works the other way, to let a remote machine reach a daemon
    behind your firewall. SSH cannot forward a Windows named pipe, so a Windows host is
    reached through its TCP port as before; the pipe serves clients on the same machine.
    For a server in a container, `imperium remote connect <host> --socket --server-dir <host
    folder>` reads `<folder>/endpoint.json` with `cat` over SSH (so `imperium` need not be on the
    host, and nothing is started there) and forwards `<folder>/daemon.sock`; the folder must be
    absolute and free of quotes and control characters. The SSH account must be the socket's
    user, since the socket stays 0600.
- <a id="remote-tls-listener"></a>**Remote TLS listener (implemented, server package stage 5):**
  off unless `remote.tls.listen` (`ip:port`) is set; every `remote.tls.*` key is read only from
  the user's own `config.toml` and the environment. A non-loopback address also needs
  `remote.tls.allow_non_loopback = true`. It serves the same JSON-RPC as the loopback WebSocket,
  on `/rpc` only, over TLS 1.3 only (rustls, ALPN `http/1.1`, no client certificates); TLS 1.2
  and plain HTTP fail the handshake.
  - Token: the secret `remote.tls.token_secret` (default `imperium-remote-token`; the
    directory store on a server, the user's secret store elsewhere), at least 32 bytes of
    visible ASCII (for example `openssl rand -base64 32`), separate
    from the per-launch local token. Without it, or with a shorter one, the listener stays off and
    the daemon logs why (naming the secret, never its value). Once TLS is up the token
    (`Authorization: Bearer <token>`, or the subprotocol `imperium.token.<token>`) is the first
    thing checked, in constant time, before any failure counter and before any WebSocket frame;
    any path but `/rpc` is 404 after it and 401 before it. One request per connection.
  - Certificate: the operator's PEM chain and key from `remote.tls.cert_secret` and
    `remote.tls.key_secret` (both or neither: one alone keeps the listener off), else a P-256 key
    and self-signed certificate made under `<data>/tls/` (key mode 0600, or a protected DACL on
    Windows), kept across restarts and renewed with the same key. A key file that other users
    can read, or that is not a plain file, keeps the listener off on every OS: on Unix any group
    or other mode bit, on Windows any DACL entry allowing someone other than the user, SYSTEM or
    the Administrators. This covers the kept generated key and, when secrets are a folder of
    files (`secrets.store = "directory"`), the operator's key secret file; other secrets keep
    the directory store's one-time warning. The pin is
    `sha256/<base64>` of the certificate's SubjectPublicKeyInfo; the daemon writes the address
    and pin to `<data>/tls/listener.json`, which `imperium server info` prints; each start
    removes it first, so a listener that is off shows none. The port is hidden from sandboxed
    commands whatever the address.
  - Client: `imperium remote add <name> wss://host:port --pin sha256/...` records the listener and
    the token, and `imperium --remote <name>` connects with a pinned verifier in `imperium-client`
    ([05](05-tools-and-isolation.md#tls-remotes)). A recorded remote (`RemoteRecord`) is the endpoint
    file's fields plus an optional `pin`, and a TLS remote's record has no `token`; the daemon's own
    endpoint file and the wire are unchanged.
  - Admission (`remote_tls::admission`, a pure state machine): at most 16 new handshakes a
    second per address and 64 overall, the excess waiting in a queue of 64 (2 s each, the oldest
    dropped when full); at most 32 unauthenticated connections, each closed if TLS and the
    upgrade are not done in 10 s, a newcomer evicting a random one when full; after 5 failures a
    minute from an address each further 401 is delayed (1 s, doubling, up to 30 s) in a tarpit of
    16 (the oldest closed unanswered when full), so delayed 401s never hold pre-auth slots; 64
    connections in all, 16 of them only for authenticated ones. A correct token is never
    delayed. Under a flood of 100 connections a second from the owner's own address an attempt
    gets in with probability at least 0.15 (`AdmissionParams::owner_survival`), so a client
    retrying with back-off gets in within 30 attempts more than 99 % of the time.
  - A connection here has no peer process: the calls taken only from the local socket stay
    refused, and on a server the desktop-only ones answer `-32010`.
- **Event subscriptions (implemented):** a new connection receives every notification it may,
  as before. `events.subscribe` with `topics` narrows it to those topics (a notification method
  such as `session.event`, a prefix such as `session.*`, or `*` for everything again) and
  later calls add to them; `events.unsubscribe` removes topics, or, on a connection still
  receiving everything, mutes them. Both return the current choice (`topics`, which is `null`
  while everything is received, and `muted`). The choice is applied after the existing rules
  (a restricted connection's allowed list, benchmark progress withheld from a paired phone,
  resource snapshots only for `system.resources_subscribe`), so it can only narrow: naming a
  topic the connection could not receive changes nothing. A connection may name at most 128
  topics; a malformed topic gets `-32602`. Paired phones may not call these methods. Replies
  to calls are never filtered, and `session.subscribe` still returns a session's history.
- **Discovery (implemented):** on start the daemon writes `<data>/daemon.json` (URL, token,
  PID, protocol version, and the local socket's address when `daemon.socket` is on, as it is by default), readable
  only by the user (mode 0600 on Unix; per-user directory ACL on Windows), and removes it on
  shutdown. Clients that find a `socket` there try it before the URL. It holds a lock on `<data>/daemon.lock`, so only one
  daemon runs per user; a second start exits with "already running". A daemon killed without
  cleanup leaves a stale `daemon.json`, which the next start overwrites. A client that finds no
  daemon behind the file starts one ([shared daemon lifetime](#shared-daemon-lifetime-implemented)).
- **OpenAI-compatible API (implemented):** a second, optional listener for other tools, off
  until `api.openai_compatible.enabled`. It serves `/v1/models` and `/v1/chat/completions` over
  HTTP on `api.openai_compatible.bind` (loopback only unless `allow_lan` is set) and requires its
  own bearer token, which lives in the secret store as `api.openai-token` and is neither the
  daemon's token nor ever written to the config or logs. Its calls go through the residency
  controller like any other and count toward budgets as the `api` source
  ([04](04-models-and-routing.md#openai-compatible-local-api-implemented)). `api.get`,
  `api.set` (which saves the settings and starts or stops the listener at once; a stop returns
  once the listening socket is closed, calls in flight getting up to a second to finish), and
  `api.token` (show or rotate) manage it over the JSON-RPC socket. `api.set` and `api.token`, and
  `config.set` of any `api.…` setting, are answered only to a process of the user's own on the
  local socket (`peer::may_grant`: not an agent's command, a hook or an MCP server, which carry
  the spawn mark, not one under `sshd`, not loopback TCP, not a paired phone, and nobody on a
  server; `-32005` otherwise), so the desktop's Settings → API makes them through the app's own
  connection; `api.get` holds no token and stays open.
- **Handshake (implemented):** every connection's first call must be `system.handshake`
  (client name/version and protocol version). Other calls before it fail with `-32002`. The
  daemon refuses a different protocol major with `-32001`. `system.ping` returns uptime.
- **Sessions (implemented):** `session.create` (the caller is subscribed), `session.list`
  (each summary carries `created_at`, from when the session's journal was started),
  `session.subscribe` (returns the session's event history so far, all of it or from the optional `after` index on, then streams new
  events with no gap or duplicate), `session.search` (searches running and archived sessions'
  content: the best match per session with an excerpt, highlights, and the history event to
  open at; see [17](17-memory.md#session-search-implemented)), `session.export` (a session's
  transcript as Markdown or JSON, from the journal, so archived sessions work too; the CLI's
  `imperium session export`, also spelled `sessions`; exports are verbatim and may hold
  secrets an agent read, which is why the result carries a `warning` when one looks like a
  credential; the [redaction pass](#redaction-before-sharing) is not applied to it),
  `session.bundle`, `session.bundle_read` and `session.bundle_remove` (a redacted copy to share; see
  [session bundles](#session-bundles)), `session.send`, and
  `session.respond`. Events arrive as
  `session.event` notifications. `session.send` takes an optional `mode` (`queue`, the
  default: run now, or after the current turn; `steer`: join the running turn) and `agent_id`
  (a running subagent), and `attachments` (files staged with `session.attach`, which references
  a file inside the session's folders or copies it into the session's attachments folder), and
  returns the message's `id`; `session.queue` lists, edits, or
  removes queued messages ([03](03-agent-engine.md#queueing-and-steering)). `voice.transcribe`
  turns recorded speech into text through `[media.transcription]`
  ([07](07-desktop-ui.md#attachments-and-voice-input-implemented)). `session.agents`
  lists a session's agents with their kept state and `session.agent_resume` gives a finished
  subagent a follow-up ([03](03-agent-engine.md#agent-state)). `session.control` changes a running session between turns:
  its usage-limit policy, what it watches, its model (without loading it; the next turn
  compacts the conversation to fit, [03](03-agent-engine.md#switching-models-and-compaction)),
  or compaction now, pins it (`set_pinned`) or renames it (`rename`; both kept across restarts
  and announced as `session.updated`); model switches and compaction are refused with `-32006` while a turn runs,
  and compaction with `-32007` when the conversation cannot fit.
- **Terminals (implemented):** `terminal.open` starts a
  shell in a session's working folder and attaches the caller; `terminal.list`,
  `terminal.attach` (the kept output from `since`, base64, with its `seq` and whether some was
  already dropped from the 1 MiB ring), `terminal.detach`, `terminal.input` (base64, at most
  64 KiB), `terminal.resize` (clamped) and `terminal.close`. Output (`terminal.output`, with the
  `seq` of its first byte; at most 64 KiB and one per 16 ms per terminal) and exits
  (`terminal.changed`) go only to the connections attached to that terminal, on the connection's
  own channel, never through the broadcast path or the topic choice; a notification may arrive
  before the reply of the call that attached, so a client places output by `seq`. A connection
  more than 1 MiB behind gets `{lagged: true}` and nothing more from that terminal until it
  attaches again with `since`. A connection that closes is detached from everything it was
  attached to, so a terminal nobody watches ends after an hour. **Every method whose name holds
  `terminal` is answered only to the installed desktop app:** on its first such call a
  connection must have come in on the local socket, be the `imperium-desktop` installed beside
  `imperium-core` (`app_identity::InstalledApp`, as for plugin approvals) and pass
  `peer::may_grant_app` (nothing showing an agent or SSH, [05](05-tools-and-isolation.md)); the verdict is kept for the
  connection. Anyone else (loopback TCP, so every page and mod frame; any holder of the token,
  so an agent's command, an MCP server, a hook, a plugin or an `imperium` command an agent
  runs, even one calling itself the desktop app and holding a `desktop` lease; a paired phone,
  by its scopes) gets `-32005`. Terminals are uncapped and run outside every isolation tier
  ([05](05-tools-and-isolation.md#the-users-terminals-implemented)), so this gate is what keeps
  agents from stepping around their caps and permission rules through one. `config.set` of a `terminal` setting (which also unsets, with a null value) is gated on its decoded key and needs only the user's own process (`peer::may_grant`), so `imperium config set terminal.shell` from your terminal works and an agent's command does not. Nor does one typed in the app's own Terminal pane: that shell carries the spawn mark (`IMPERIUM_SPAWNED_BY_DAEMON=1`), so the grant check refuses it like an agent's command; change the terminal settings from a terminal of your own or the app's Settings.
- **Files (implemented, read side):** `files.roots` lists a session's folders (its worktrees
  when it works in them, then its scratch folder) as `{index, label, path, kind}`, and
  `files.read` takes `{session_id, root, path, offset?, length?}` and returns a `FileContent`:
  text (at most 1 MiB a read, from a byte offset that is moved to the next character, with
  `next_offset` while more follows; UTF-8, with a byte-order mark dropped, or UTF-16 with one;
  invalid bytes shown as U+FFFD with a `note`), an image (PNG, JPEG, GIF, WebP, BMP or ICO by its
  first bytes, not its name, up to 10 MiB, as base64), or `binary` (a NUL in the first 8 KiB, or an
  image over 10 MiB). `etag` comes from the size, the modification time and a hash of the first
  64 KiB. Paths are relative to a root and spelled with `/`; a leading `/` or `\`, `..`, a colon
  (a drive or a stream name) and Windows device names (`NUL`, `CON`, `COM1`, `LPT¹` and the rest,
  with any extension or trailing dots and spaces) are refused on every OS. **Scope and safe
  opening:** when a session is created the daemon canonicalises each root once and records its
  file identity in the session record (`root_ids`; an older record gets it at its next start).
  A root's directory is opened on the first call, without following a link at any component
  (`openat2` with `RESOLVE_NO_SYMLINKS` on Linux, where a host that refuses the call gets no
  files rather than an open that follows links; a walk with a no-follow open per component
  elsewhere, a junction refused on Windows), and every file is opened through that handle, which
  refuses `..` past the root and links that leave it, without blocking and only when it is a
  regular file. A root whose folder was replaced by a link, or whose path now leads elsewhere,
  is refused; a plain folder at the same canonical path with another identity (a remount, a
  folder made again) is accepted and recorded again. At most 64 directory handles are open across
  all sessions (an LRU); a session's handles close before it is archived or deleted removes
  anything (and a close waits at most 3 s for reads in progress); while the working folders are being moved the sessions' roots open nothing and reads answer that the folders are being moved. Refused for archived and remote sessions. Answered only to the user's own process, as `session.run_tool` is (the desktop makes its `files.*` calls through `runtime_user_call`, its own connection): a paired phone, a process an agent ran (it carries the spawn mark), a plain token holder on loopback TCP and anyone under `sshd` get `-32005`; the desktop app is the user's own process, and on a server every token holder is let in.
  Agent deny rules do not apply: the viewer is the user's.
  **Listing and locate:** `files.list` takes `{session_id, root, path?, show_ignored?}` and returns at most 2,000
  entries (`truncated` when more), folders first, each `{name, kind, size, modified_ms, ignored?, link_outside?}`
  with `kind` `file`, `folder`, `link` or `other` (a pipe, socket or device, never opened). Entries a
  `.gitignore` hides (the files from the root down to the listed folder, read through the same held
  directory; the deepest file with an opinion decides, `!` negations work, a nested file applies to its own
  folder and below) and `.git` are left out unless `show_ignored`, and then carry `ignored`; a folder that is
  itself ignored lists as empty. A link is listed as `link` and never followed; `link_outside` marks one
  whose target leaves the root, and listing through it is refused. `files.locate` takes `{session_id, path}`,
  an absolute path or one relative to the working folder (the first folder), resolves links, and returns
  `{root, path}` for the deepest root that holds it (the path need not exist); a path inside none of the
  session's roots, another session's worktree or a link that leaves included, is refused with the reason.
  Both are refused to a phone and to anything but the user's own process, like the other `files.*` calls.
  **Consistent reads, stat and baseline (0.106):** a `files.read` with neither `offset` nor `length` of a
  text file of at most 4 MiB encoded is the *editable read*: the whole file in one response, read from
  one open handle, with `hash` (the SHA-256 of exactly the bytes returned: the text encoded back with
  the reported `encoding` and `bom` gives those bytes, however the file changed during the read),
  `file_id` (device and inode, or volume serial number and file index), `bom`, `eol` (`lf`, `crlf`,
  `mixed` or `none`; a lone CR is `mixed`, and `eol_majority` says which ending most lines have) and
  `writable`, with `write_refusal` and `needs` (`secret` for the safety floor's secret files such as
  `.env`, `harness` for `.imperium/`, `.claude/`, `.mcp.json` and `.claude-plugin/`) saying what a
  save of it (`files.write`) would refuse or ask. A paged read (any `offset` or
  `length`) carries `file_id`, `size` and `modified_ms` on every page, so a viewer can tell a file
  changed between pages, and is never writable. A file is refused for a save, but still shown, when it
  is in a `.git` folder or a repository's git folder, in the daemon's own folders (`<data>` and
  `<config>` by identity, so a bind mount of them under a root is refused too; the folders of sessions
  under `workspaces.root` and the worktree folders are not), has more than one hard link, is over 4 MiB,
  is not a regular file, or does not decode losslessly (invalid UTF-8, UTF-16 without a mark).
  **Saving (0.123):** `files.write` saves the user's text to a file in one of the session's roots. It is
  answered only to the installed desktop app, behind the gate of `terminal.*`, and to nobody on a
  server. It takes `{session_id, root, path, base: {hash, file_id} | null, create?, text, encoding
  (utf8, utf16le, utf16be), bom, confirmed?}` and returns `{hash, file_id, size, modified_ms, note?}`.
  The save happens under the file's shared lock and only when the file still has the base's identity
  and hash. Otherwise it fails with `FILE_CONFLICT` (`-32011`), whose `data` is the file's current state
  or `{deleted: true}`. A file held for more than 5 seconds fails with `FILE_BUSY` (`-32012`). Files in
  git folders, in the daemon's own folders or with several hard links are refused with `-32005`. Secret
  and harness files need `confirmed` and otherwise answer `-32005` with `data: {needs}`. Text is at most
  4 MiB, as sent and encoded; UTF-16 needs a byte order mark.
  On a release daemon the gate of `terminal.*` and `files.write` also refuses a development build of the
  desktop app, and an app that does not say how it was built. The daemon reads this from the app's
  executable. A development daemon accepts either; that path exists for development only and is never
  shipped.
  A save writes a new file beside the old one, flushes it and renames it over the old one through the
  held folder, after comparing and judging the target once more, so a crash or a full disk leaves the
  old text or the new one. The new file gets the old one's group, permissions, access list,
  attributes and, on Windows, named streams. **The fallback is a write in place**, and the result's
  `note` says so and why: the file belongs to another user, is compressed, sparse or encrypted, or
  has something that cannot be copied; it is on FAT, exFAT or a network share (Windows), or on FAT,
  exFAT or SMB (macOS); or, on Windows, neither rename (with POSIX semantics, then the older one) is
  supported or a program goes on holding the file. A crash during a write in place can leave the file
  part old and part new.
  The open is judged on what it opened: the parent folder first, then the target relative to it without
  following its last component (a link inside the roots is read and the open starts again from its
  target), then a device check against the parent; the final path and the identity chain of the
  ancestors come from the open handle (`openat(fd, "..")` on Unix, the handle's final path on
  Windows), never from the spelling asked for. `files.stat` takes `{session_id, files: [{root, path}],
  with_hash?}` (at most 50) and returns `{files: [{root, path, exists, size?, modified_ms?, file_id?,
  hash?, folder?, refusal?}]}` (a folder says `folder`; a file the open refused says `refusal`; an entry with no `file_id` and no `hash` means unknown, never unchanged); `files.baseline` takes `{session_id, root, path}` and returns `{source, text?,
  agent_changed_this_session}`, the file at the session's last checkpoint (`checkpoint`), else at
  `HEAD` (`head`), else `none` for a new file. Both open like `files.read`, are refused to a phone and
  to anything but the user's own process, and are not offered to agents.
  **The shared file lock:** every writer in the daemon takes one lock per file (`imperium-tools`
  `file_locks`): the agents' `write_file` and `edit_file` (after the permission check, any approval and
  the hooks, so a waiting approval holds nothing, and again after re-resolving the path under the lock,
  at most three tries), `session.rewind` and `session.review_hunk`'s revert. The key is the final path of
  an opened handle, folded to lower case on Windows and macOS, and for a missing file the final path of
  its nearest existing ancestor with the names below it; a set of keys is taken in sorted order and,
  when one is busy, everything is let go and the busy one waited for, so a rewind never holds a file
  while a tool has another of its files. The `test-hooks` feature of `imperium-tools` and
  `imperium-core` (on only for tests) parks code at named points (`after_open`, `after_parent_open`,
  `before_lock`) for the tests' barriers.
- Schema defined in Rust (`imperium-protocol`) and exported to TypeScript with `ts-rs` into
  `packages/protocol/src/generated/` whenever `cargo test` runs. `scripts/check-rust.sh` (run
  by CI) fails if the checked-in files differ. The pnpm package `@imperium/protocol`
  (`packages/protocol`) re-exports them; its `src/index.ts` is generated by
  `scripts/generate-index.mjs` on every typecheck and is not checked in.
- Versioned: `ProtocolVersion { major, minor }` in the handshake (currently 0.132: 0.5 added the `permissions.*` methods, environment permissions, and suggested rules on approvals; 0.6 added the `budgets.*` methods and notifications, `confirm_budget` on `session.send`, and the `-32008` budget error; 0.7 added the `local_model_waiting` session event and the local model rows' context, layer and memory fields; 0.8 added `session.attach`, `attachments` on `session.send`, queued messages, `turn_started`, and `steered`, and `voice.transcribe`; 0.9 added `session.control` `set_effort`, the `effort` and `reasoning` fields of session summaries and control results, `reasoning` on model rows, and `effort` on `spawn_agent`; 0.11 added the `model.residency` notification; 0.12 added `session.checkpoints`, `session.rewind`, and the `session.checkpoint` notification; 0.13 added `personalities.list`; 0.14 added `session.review`, `session.review_hunk`, `session.review_commit`, and `session.review_pull_request`; 0.15 added `session.export` and `kept_context` on `context_compacted`; 0.16 added `session.branch`, `session.compare` and `session.compare_pick` and the `branched_from` and `comparison_id` fields of session summaries; 0.17 added `session.control` `set_permission_mode` and the `permission_mode` fields of session summaries and control results; 0.18 added `session.browser_control`, `session.browser_act`, and the `browser_control` and `preview_changed` session events; 0.19 added `api.get`, `api.set`, `api.token` and the `source` budget scope for the OpenAI-compatible API; 0.20 added `workspaces.where`, `workspaces.move`, `workspaces.open`, and the `workspaces.progress` notification; 0.21 added `models.bench`, `models.bench_results`, `models.bench_cancel` and the `models.bench_progress` notification for the local model benchmark; 0.22 added the `environments.agent_*` methods, `agents` on environments, and made `persistent_agent` and `agent_session_id` deprecated aliases that a later version removes; 0.23 added the `builtin` field of environments (the Home environment, and `session.create` with neither environment nor project starting there); 0.24 added the `draft_model`, `draft_max`, `draft_min` and `draft_gpu_layers` settings of local models (`LocalLaunchSettings` and `LocalLaunchEffective`), `draft_in_use` and `draft_notice` on `models.config` rows, and `draft_model` and `draft_notice` on the active local models of `system.resources`; 0.25 added the `access` argument of `spawn_agent` (`write` gives a subagent git worktrees of its own); 0.26 added `events.subscribe` and `events.unsubscribe` and the optional `socket` field of the discovery file; 0.27 added the `initiative.*` methods, `initiative.changed` and `initiative.notice` notifications, `initiative` on environment agents (off by default), and `started_by` on session summaries; 0.29 added `environments.config`, the `subfolder` and `read_only` options of `session.create` and the `read_only` field of session summaries, and the `environment` field of schedule rows; 0.31 folded the project-private and project-shared memory scopes into the environment scope of the memory tools (`memory_remember`, `memory_search`, `memory_read`) and the `memory.write` settings, and accepts `project`, `project-private` and `private` as names for `environment` in this version only, see [17](17-memory.md#names-kept-for-one-protocol-version); no method or type changed; 0.32 added `permissions` (an agent permission profile: MCP server and plugin allowlists and a local-files-only lock) to environment agents and to `environments.agent_create` and `environments.agent_update` (0.28 and 0.30 are not used); 0.33 added `mods.inspect` and `mods.install`, the daemon side of `imperium mods install` and `imperium mods update` (CLI methods, with no generated TypeScript types; a paired phone cannot call them), the `opt_in` and `modified` fields of `mods.list` rows, and the `url` and `headers` fields of `[[hooks]]` and the `session.end`, `turn.start`, `turn.end` and `permission.requested` hook events (no session event or desktop type changed), see [06](06-extensibility.md#hooks); 0.34 added the `main_context` and `trusted` fields of `mods.list` rows, and `main_context` on `mods.inspect` results, `trusted` on its installed mod and on `mods.install` params (a mod that asks to run in the app's own window, and the user's confirmation of it), see [06](06-extensibility.md#trusted-main-context-mods-implemented); hooks may answer `tool.before` and `prompt.submit` with a rewrite, which changes no protocol type, see [06](06-extensibility.md#rewriting-hooks-implemented); 0.35 added browser tabs: the `tab` and `tabs` fields of the `browser_view` session event and of `BrowserPage` (the result of `session.browser_control` and `session.browser_act`), the `BrowserTab` type, and the `new_tab`, `switch_tab` and `close_tab` actions of `session.browser_act`, see [05](05-tools-and-isolation.md#fetch-cache-and-robotstxt-implemented); 0.36 added `models.disabled` (the specs of models the user switched off) as `disabled` on `models.config` results and `models.set_config` params, `default_model` on `models.config` results, `enabled` on local model rows (`models.local`) and on `models.config` local rows, and the `weights_bytes`, `layers`, `gpu_layers`, `vram_bytes` and `ram_bytes` memory-estimate fields of `models.config` local rows, see [04](04-models-and-routing.md#disabled-models-implemented); 0.37 added `mcp.login` and `mcp.logout` and the `sign_in` field of the status of `mcp.list` servers (OAuth sign-in for remote MCP servers, see [05](05-tools-and-isolation.md#oauth-for-remote-servers-implemented)); 0.38 added knowledge agents: `AgentSummary.knowledge` (the `KnowledgeCard` and its parts), the `knowledge_changed`, `question_asked` and `question_answered` session events, `session.agent_knowledge`, and the `knowledge` argument of the `spawn_agent` tool and the `ask_agent`, `list_knowledge_agents` and `keep_as_knowledge` tools, see [21](21-knowledge-agents.md); 0.39 added `session.agent_ask`, with which the user asks a knowledge agent a question (see [21](21-knowledge-agents.md)); 0.40 added the `interactive`, `trusted` and `notes` fields of the `mods.install` result (what the daemon counted of an approval, see [06](06-extensibility.md#who-may-grant-trust-and-approval-implemented)); 0.41 added `session.tools`, `session.run_tool` and `session.tool_result`, the daemon side of the MCP server bridge `imperium mcp-serve --tools` (CLI methods, with no generated TypeScript types; a paired phone cannot call them), see [20](20-claude-harness.md#exposing-imperiums-own-tools-implemented); 0.42 added `agents` (`AgentFileInfo`) to `mcp.list` results and the `agent` argument of the `spawn_agent` tool, the named agents of agent files, see [06](06-extensibility.md#named-agents-implemented); 0.43 added `auto` to the permission-mode values (`session.control` `set_permission_mode`, `permission_mode` on session summaries and control results, and `permissions.mode`; no method or type changed, see [05](05-tools-and-isolation.md#auto-mode-implemented)); 0.44 added `system.lease` and `system.lifetime`, the error code `-32009` (the daemon is stopping), and the types `LeaseKind`, `LeaseInfo`, `LifetimeMode`, `LifetimeStatus`, `WorkKind` and `WorkInfo`, see [shared daemon lifetime](#shared-daemon-lifetime-implemented); 0.45 added `session.eval_create`, `session.eval_result` and `session.prompt_preview`, the CLI-only methods of `imperium run`, which start an evaluation session (a harness variant, subagent recordings, a root model of its own, unattended permission handling) in the daemon, with no generated TypeScript types and no access for a paired phone or any client but the `imperium` command, see [03](03-agent-engine.md#running-evals-through-the-harness-implemented); 0.46 added `pool_max` to `LocalLaunchEffective` (the KV pool's ceiling, which the `kv_pool_bytes`, `required_bytes` and placement of `models.config` local rows are now worked out for, see [07](07-desktop-ui.md#model-configuration-dialog-implemented)); 0.47 added `session.files` (the file search behind `@` mentions, with the `SessionFile` type), `session.init` (`/init`) and the `mention` option of `session.attach`, see [07](07-desktop-ui.md#file-mentions-and-init-implemented); 0.48 added `session.builtin` (the built-in slash commands `init`, `code_review` and `security_review`, with the `BuiltinCommand` type; `session.init` stays as the same call for `init`), see [07](07-desktop-ui.md#file-mentions-and-init-implemented); 0.49 added `plugins.marketplace_add`, `plugins.marketplace_list`, `plugins.marketplace_refresh`, `plugins.marketplace_remove` and `plugins.browse` (plugin marketplaces, with the `MarketplaceInfo`, `MarketplaceKind`, `MarketplaceRefresh`, `PluginListing` and `PluginComponents` types), see [06](06-extensibility.md#plugin-marketplaces); 0.50 added `plugins.inspect` (inspect a marketplace plugin, with the `PluginPreview`, `PluginHookRun`, `PluginServerRun` and `PluginInstalled` types), see [06](06-extensibility.md#plugin-marketplaces); 0.51 added `plugins.install` (install a marketplace plugin, withheld when it has code, with `PluginsInstallParams` and `PluginsInstallResult`), see [06](06-extensibility.md#plugin-marketplaces); 0.52 added `plugins.list` and `plugins.uninstall` (list every plugin folder with its origin, approval kind and gate verdict; uninstall one to `config-trash` with its record, `config.undo` restoring both), the `id`, `origin`, `withheld` and `withheld_reason` fields of `mcp.list` plugins, and the `sha256` and `record` fields of `config.changes` entries, see [06](06-extensibility.md#plugin-marketplaces); 0.53 added `plugins.set_enabled` (turn a plugin on or off for the user or one environment) and `plugins.update` (replace a marketplace plugin with its source's current content, withheld when it has code), `EnvironmentInfo.plugins` (the `EnvironmentPlugins` lists), the `environment` param of `plugins.list` and its `decided_by` field, see [06](06-extensibility.md#plugin-marketplaces) and [14](14-projects-and-automation.md); 0.54 added `plugins.set_secret` and `plugins.delete_secret` (saved secrets for a marketplace plugin's `${VAR}`, with `PluginsSetSecretParams`, `PluginsDeleteSecretParams` and `PluginsSecretResult`), `delete_secrets` on `plugins.uninstall`, and `required_secrets` and `missing_secrets` on `plugins.list` rows, see [06](06-extensibility.md#plugin-marketplaces); 0.55 added `plugins.suggestions` and `plugins.dismiss_suggestion` (the marketplaces and plugins a trusted project's `.imperium/config.toml` offers, and dismissing one offer or muting a project, with `PluginsSuggestionsResult`, `SuggestedMarketplace`, `SuggestedPlugin` and `PluginsDismissSuggestionParams`; offers add, fetch, install and enable nothing), see [06](06-extensibility.md#plugin-marketplaces); 0.56 added `plugins.approval_challenge` and `plugins.approve` (a single-use challenge bound to the connection, the plugin's hash and run-summary digest, and the approval that answers it, with `PluginsApprovalChallengeParams`, `PluginsApprovalChallengeResult`, `PluginsApproveParams` and `PluginsApproveResult`; taken only from the desktop app installed beside `imperium-core` on the local socket, and no approval counts yet), see [06](06-extensibility.md#plugin-marketplaces); 0.57 added `pull_requests.bind`, `pull_requests.unbind` and `pull_requests.status` (a session's bound pull request and the daemon's cached `PrStatus` of it, with `PullRequestsBindParams`, `PullRequestsUnbindParams`, `PullRequestsUnbindResult`, `PullRequestsStatusParams`, `PrStatus`, `PrState`, `PrChecks`, `PrReview`, `PrConflictState`, `PrMergeMethod` and `PrAutoMerge`) and the `pull_requests.changed` notification (`PullRequestsChangedParams`: the session and its new status, or none after an unbind); a paired phone may call `pull_requests.status`, and `session.control` `watch` and `unwatch` are aliases for bind and unbind, see [14](14-projects-and-automation.md#github-auto-fix); 0.58 added `SessionSummary.pull_request_url`, the link of the pull request a session is bound to (the binding itself is kept in the session's record across restarts, and `session.review_pull_request` binds the pull request it opens), see [14](14-projects-and-automation.md#github-auto-fix); 0.59 added the `tool_search` and `call_tool` tool definitions (reactive tool loading; the loader is off by default and not yet a setting) and the `tools_loaded` session event (`ToolsLoaded`, with `ToolLoadVia`: the names of tools whose parameters a `tool_search` showed, or that ran through `call_tool`); 0.60 added `pull_requests.auto_merge_challenge` and `pull_requests.set_auto_merge` (turn GitHub's auto-merge on for a session's pull request, with `PullRequestsAutoMergeChallengeParams`, `PullRequestsAutoMergeChallengeResult` and `PullRequestsSetAutoMergeParams`: turning it on needs a single-use challenge bound to the connection, the pull request's address, the head commit and the merge method, and is answered only to the desktop app installed beside `imperium-core` on the local socket; turning it off needs no challenge and any local caller may send it; a paired phone may send neither), see [05](05-tools-and-isolation.md#auto-merge-the-desktop-app-alone-implemented) and [14](14-projects-and-automation.md#github-auto-fix); 0.61 added `worktree_dir` to `EnvironmentInfo`, `EnvironmentCreateParams` and `EnvironmentUpdateParams`, the environment's own git worktrees folder, which replaces `sessions.worktree_dir` for its sessions and writer subagents (an empty value on update clears it), see [14](14-projects-and-automation.md#worktrees); 0.62 added `plugins.inspect_folder` (`PluginsInspectFolderParams`: the installed folder's name; the answer is the same `PluginPreview` as `plugins.inspect`, read from the folder itself, with the content hash and run-summary digest the load-time gate computes, so the trust view can list what a folder that did not come from a marketplace would run and `plugins.approval_challenge` and `plugins.approve` bind that hash and digest; a paired phone cannot call it), see [06](06-extensibility.md#plugin-marketplaces); 0.63 added `pull_requests.set_monitor` (`PullRequestsSetMonitorParams`: a session's `auto_fix` switch for its pull request, which lets new reviews and comments from people with write access wake it, refused for a pull request the signed-in account did not open; `auto_archive_on_close`; `ack_untrusted`, which clears the card's notice that the session handled review text written by others; not for a paired phone), the `trigger` (`ci`, `review`, `conflict`; the merge-conflict wake sends `conflict` and needed no protocol change, see [14](14-projects-and-automation.md#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9)) and `comment_ids` fields of `autofix.event` (`AutofixEventParams`) and `PrStatus.ignored_comments` (comments from people without write access that woke nothing), with `PrStatus.auto_fix` and `untrusted_handled` now acting, see [14](14-projects-and-automation.md#review-comment-wake-implemented-stage-7-protocol-063); 0.64 added the optional `text` of `ApprovalInfo` (the exact text of a request whose text may be edited, a `reply` to a review thread) and of `approvals.respond` (`ApprovalRespondParams`: the user's own text, defanged and used instead of the proposed one; refused for any other request and from a paired phone), and the `replied`, `reply_declined` and `held` statuses of `autofix.event`, see [14](14-projects-and-automation.md#replies-fix-ci-on-the-wake-path-and-the-budget-implemented-stage-8-protocol-064); 0.65 added the optional `user_only` of the `permission_requested` session event (the daemon marks a request only the user may answer: an extension install or removal, or a write to a project's extension files, judged on the resolved path; the `imperium mcp-serve` harness refuses to answer it), the optional `kind` (`skill`) of `PluginsInspectFolderParams`, `PluginsApprovalChallengeParams` and `PluginsApproveParams` (approve a skill folder under `<config>/skills`, which an agent installed, with the same challenge as a plugin; a skill preview has `source_kind` `skill`) and `withheld_reason` on the `mcp.list` skills (`SkillInfo`: an agent-installed skill the load-time gate withholds until it is approved), see [06](06-extensibility.md#agents-manage-the-app-config-implemented); 0.66 added `HandshakeResult.server` (the daemon runs in [server mode](#server-mode-implemented); `false` from an older daemon) and the error code `-32010` (`UNAVAILABLE_ON_SERVER`, with `data: {feature}`, `feature` one of `plugin_approval`, `auto_merge_enable`, `terminal_grant`, `secret_write`, `mcp_login`, `container_tier` and `vllm_docker`); no method was added or removed; 0.68 added the `thinking_delta` and `thinking_finished` session events (`SessionEvent`: a thinking model's reasoning, streamed as it thinks and closed with its duration, for display only; `thinking_delta` carries the optional `at_ms` of its fragment; no method or other type changed; a client older than 0.68 does not know the events, so it must ignore them: `imperium chat` before 0.68 stops on a session event it cannot parse, and older desktop builds draw nothing for it), see [03](03-agent-engine.md#thinking-display-only-implemented); 0.69 added the optional `configured_window`, `reserved_output_tokens` and `allocated_context` of the `context_breakdown` session event (the model table's `context_window`, the `max_tokens` the call reserved for the reply, and the context a local server holds for the agent; each left out when unknown, so an older client ignores them and a newer one reads an older daemon's event without them), which let the context view draw used, pre-allocated buffer and unallocated up to the configured maximum, see [07](07-desktop-ui.md#setting-up-models-implemented); no method was added or removed; 0.70 added `models.rescan` (`ModelRescanParams`, `ModelRescanResult`: scans the model folders and the download folder again and returns the listing with `found`, `added` and `removed`; it starts and enables nothing), `local_enabled` on `models.local` (`LocalModelListResult`: the global switch `models.local.enabled`, off by default, read as on from an older daemon) and `own_enabled` on its rows (`LocalModelRow`: the model's own switch, where `enabled` now also says the global switch is on), see [04](04-models-and-routing.md#local-models-are-off-by-default-implemented); 0.71 added the `browser_control` feature of `-32010` (`server_features::BROWSER_CONTROL`), and `session.browser_control` and `session.browser_act` are now answered only to the desktop app installed beside `imperium-core` on the local socket (`permission denied` for a paired device, a mod's page, a plain token holder and any other local process; `-32010` on a server), so the desktop's Browser panel sends them through the app's own `browser_control` and `browser_act` commands; no type changed, see [05](05-tools-and-isolation.md#the-browsers-debugger-pipe-and-profile-implemented); 0.72 added `session.erase` (`SessionEraseParams`: `session_id`; answers `Accepted`), the desktop app's permanent delete of a session, running or archived, with its transcript and stored data; the daemon answers it only to the installed desktop app on the local socket (any other caller, including a paired phone, gets `-32005`, and a daemon in [server mode](#server-mode-implemented) `-32010` with the feature `session_erase`), and `session.delete` is now answered only to the user's own process on the local socket (the `imperium` command, the desktop app, an evaluation run for its own session; an agent's command, a mod, a paired phone or a plain token holder gets `-32005`, and a server `-32010` with the feature `session_delete`), see [14](14-projects-and-automation.md#archiving-sessions); 0.73 added `runtime.check_update` (`RuntimeCheckUpdateParams`, `RuntimeUpdateCheck`: looks for llama.cpp's latest release at most once a day unless forced, and says what updating the server in use would download, how big it is, and whether it goes beside Imperium's builds or in a sibling of a `custom_path` folder; nothing is downloaded), `runtime.update` (`RuntimeUpdateParams`: the `release` the user approved; installs exactly that release beside the build in use, smoke-tests it, switches to it, and reports `runtime.install_progress`; the call is the user's yes, refused when the latest has changed since, and answered only to a process of the user's own on the local socket, as are `runtime.install`, whose `RuntimeInstallParams` now name the approved `release`, and `runtime.set_server`), the `digests` of `RuntimeUpdateCheck` (each file with the SHA-256 the download is checked against) and the fields `update_check` (`RuntimeUpdateCheck`) and `offers` (`RuntimeDownloadOffer`: the llama.cpp or vLLM download on offer, with its source and size) of `runtime.status`; `runtime.install` now installs the release the user approved (the latest, or the pinned one) and nothing installs without the user's yes, see [04](04-models-and-routing.md#llamacpp-updates); 0.74 changed who may `config.set` a `terminal` setting (it needs the user's own process, `peer::may_grant`, not only a token) and added `terminal.open`, `terminal.list`, `terminal.attach`, `terminal.detach`, `terminal.input`, `terminal.resize` and `terminal.close` and the `terminal.output` and `terminal.changed` notifications (the desktop app's terminals, with `TerminalInfo`, `TerminalState`, `TerminalOpenParams`, `TerminalListParams`, `TerminalListResult`, `TerminalAttachParams`, `TerminalAttachResult`, `TerminalRef`, `TerminalInputParams`, `TerminalResizeParams`, `TerminalOutputParams` and `TerminalChangedParams`; answered only to the installed desktop app on the local socket, see [protocol](#protocol) and [05](05-tools-and-isolation.md#the-users-terminals-implemented)); 0.75 added the optional `pack` of `runtime.install` (`RuntimeInstallParams`: the one build to install, as `imperium runtime install --pack` names it; left out, the builds of `runtime.llamacpp.backend` are tried) and the optional `build` of `runtime.set_server` (`RuntimeSetServerParams`: an installed llama.cpp build to switch to, the daemon's side of `imperium runtime use --build`), so the `imperium` command installs and switches builds only through the daemon, which answers both only to a process of the user's own on the local socket; an older daemon ignores both fields, see [04](04-models-and-routing.md#runtimes); 0.76 widened the `runtime` value of `LocalModelRow`, `LocalModelConfig` and `HfVariant` from `llamacpp` or `vllm` to also the Cursus runtime (the value is now `cursus`: Cursus safetensors served by `cursus-server`, see [04](04-models-and-routing.md#cursus-models-cursus-server-implemented-stage-1)); no method or field was added, but a client that matches the value exhaustively must accept it, and the generated TypeScript literal is now `"llamacpp" | "vllm" | "cursus"`; 0.77 added the optional `sandbox` of `EvalOptions` (`EvalSandboxMode`: `auto`, `require` or `none`, `imperium run --sandbox`; `auto` when left out) and of `EvalResult` (`EvalSandbox`: `mode`, `available`, `backend`, `reason`; absent from an older daemon), and the `session.eval_create` refusal of a `require` run with no throwaway sandbox (`-32602` with `data: {exit_reason: "sandbox_unavailable", sandbox}`, before any session exists); CLI-only types, no generated TypeScript; an evaluation session now starts no process on the host (its commands, background commands and runtime clients are refused, and it has no writer worktrees), see [03](03-agent-engine.md#running-evals-through-the-harness-implemented); 0.78 added `SessionSummary.reaches_further` (a turn in the session runs with more than a plain session's rights: a persistent or project agent's session, one bound to an agent, or one in an environment whose own permissions allow more, with a path grant or an allow rule; `false` from an older daemon), so a client knows which connection to start or steer a turn on without copying the daemon's rule, and made these the user's own calls in such a session, `-32005` to any caller that is not a process of the user's own on the local socket (an agent's command, a hook or an MCP server, a loopback TCP client such as a mod's page, `imperium --remote`): `session.send`, `session.builtin` and `session.init`, `session.agent_resume`, `session.agent_ask`, `session.control` `resume`, `resume_now` and `unarchive`, `session.compare` (each branch copies the session's environment, agent and starter, and gets the message; refused before any branch is made) and `session.queue` `edit` and `steer`; the daemon announces an environment's sessions again (`session.updated`) when its own permissions change, so `reaches_further` follows them; 0.78 also made `confirmed: true` on `session.review_commit` and `session.review_pull_request` the user's own call in every session when the permission rules do not already allow `git_commit` or `open_pull_request` (`-32005` to anyone else before anything is committed or pushed; asking with `confirmed: false` stays open); `session.queue` `list` and `remove`, and all of these in a plain session, stay open; on a server they stay open to every token holder, see [05](05-tools-and-isolation.md); 0.79 added the optional `harness` and `model_aliases` of `EvalOptions` (`imperium run --harness` and `--model-alias`: the Ratio harness the root agent's turns run and the model names it resolves to the run's own endpoint, `EvalModelAlias`; refused unless the user's own `ratio.enabled` is on, and an alias to anything but the run's endpoint is refused, `-32602`) and the optional `harness` of `EvalResult` (`EvalHarness` with `EvalMetric`: the package, its IR and closure hashes, its source, its reply or raised error and what it recorded; absent from an older daemon); CLI-only types, no generated TypeScript; 0.80 added the optional `ratio_tape` of `EvalOptions` (`EvalRatioTape` with `EvalTapeMode` `record` or `replay`: `imperium run --ratio-tape` records the harness's turn, or replays it from the tape the CLI read and checked, with no model call) and `tape`, `ratio_version`, `ir_version` and `tape_version` on `EvalHarness` (the recorded tape and the versions it is bound to; absent from an older daemon, which the CLI refuses for `--ratio-tape`); CLI-only types, no generated TypeScript; 0.81 added the optional `cost_currency` of the `model_call_completed` session event (`AUD` or `USD`: the currency of `cost_usd` when the Imperium Cloud gateway charged the call; absent for a cost priced locally, which is in US dollars; a client that ignores it reads the amount as before), see [04](04-models-and-routing.md#cost-accounting); 0.82 added the Imperium Cloud methods `cloud.status`, `cloud.usage`, `cloud.sign_in_start`, `cloud.sign_in_poll`, `cloud.sign_out`, `cloud.set_limits` and `cloud.open_top_up` (`CloudStatusParams`, `CloudStatusResult`, `CloudAccount`, `CloudNotice`, `CloudSignInFlow`, `CloudSignInStartParams`, `CloudSignInStarted`, `CloudSignInPollParams`, `CloudSignInState`, `CloudSignInPollResult`, `CloudSignOutParams`, `CloudSignOutResult`, `CloudUsageParams`, `CloudUsageResult`, `CloudUsageRow`, `CloudLimits`, `CloudSetLimitsResult`, `CloudPortalPage`, `CloudOpenTopUpParams` and `CloudOpenTopUpResult`), the `cloud.notice` notification (a new security notice from the gateway; not sent to a paired phone) and the `cloud_sign_in` feature of `-32010`: sign-in (the loopback flow in the system browser, or the device flow), sign-out, a `cloud.set_limits` that raises a cap and `cloud.open_top_up` are answered only to the installed desktop app or a process of the user's own on the local socket (`-32005` to a paired phone, a mod's page, a plain token holder and an agent's command), lowering a cap to any local caller but a phone, `cloud.status` and `cloud.usage` to every client (a paired phone's read scope includes them), and on a server sign-in and raising a cap are `-32010`; nothing is stored until the user confirms the account the key belongs to; 0.83 added the `resource.limited` notification (`ResourceLimited`, `ResourceAction`: a cap stopped a command, refused to start it, was nearly reached (80%), or was crossed in `warn` mode; not sent to a paired phone; no method or other type changed, and a client may ignore it); 0.84 added the file pane's `files.roots` and `files.read` (`FilesRootsParams`, `FilesRootsResult`, `FileRoot`, `FileRootKind`, `FilesReadParams`, `FileContent`, `FileKind`, `FileImage`); 0.85 added the session events `harness_call_started` and `harness_call_completed` (a Ratio harness agent's model call outside the main conversation's own chat: the frame's path, the harness, the model, and on completion the usage, how the call ended and its duration) and `conversation_labelled` (a conversation or subagent took in labelled, secret data: after each labelled turn, and for a subagent when its root labels it, with `message` 0; the conversation, the message's index and the label bits, never the text), see [03](03-agent-engine.md#ratio-harness-conversations-implemented); no method or other type changed, and a client that does not know them ignores them; 0.86 added the optional `base` of `SessionWorktree` (the commit the worktree's branch was made from; absent from records made before it) and the `warnings` of `SessionCreateResult` (what the daemon changed about the request: `worktree: true` shared the environment's folders because `worktrees.mode` is `off`; a client that ignores it sees the session as before); 0.87 added the optional `describe` of `SessionAttachResult` (set when the session's model cannot see an attached image but another model will describe it, decided by the session's own settings and model table as the agent decides at send time; absent otherwise and from an older daemon, which a client reads as not described), see [07](07-desktop-ui.md#images-for-a-model-that-cannot-see-them-implemented); 0.88 added `PhonePairResult.fingerprint` (the SHA-256 fingerprint of the phone listener's TLS certificate, absent when it serves plain HTTP) and `PhonePairParams.new_certificate` (replace that certificate first), both optional, for a `phone.allow_lan` listener that now serves HTTPS and WSS only; 0.89 added the `run_script` tool definition (code mode: a short Python program whose functions are the agent's own tools, behind `harness.code_mode`, off by default; see [03](03-agent-engine.md#programs-code-mode) and [05](05-tools-and-isolation.md#programs-code-mode)), the optional `parent_call_id` of the `tool_started` session event (for a call a program made: the id of the program's own `run_script` call; absent otherwise) and the `permission_withdrawn` session event (`PermissionWithdrawn`: `request_id` and `reason`; the daemon took a permission request back unanswered because a program waited too long for it, so the call was denied and a `session.respond` for that request is refused as expired with `-32602`); a client older than 0.83 ignores the field and must ignore the event; 0.90 added the optional `result` of the `task_finished` session event (`SubagentResult` and its parts `ResultStatus`, `ResultVerdict`, `ResultNextAction`, `ResultOwner` and `ResultLesson`: the structured `doctrine-result/1` block a subagent's final message ended with, parsed; absent when the message held none or an invalid one, and in older journals), see [03](03-agent-engine.md#structured-subagent-results-implemented); no method changed, and a client that does not know the field ignores it; 0.91 added `agent_files.list`, `agent_files.save` and `agent_files.delete` (`AgentFilesListParams`, `AgentFilesListResult`, `AgentFileEntry`, `AgentFileScope`, `AgentFileRef`, `AgentFilesSaveParams`, `AgentFilesSaveResult` and `AgentFilesDeleteResult`: the custom agent files of the user's `agents/` folder and of a project's `.claude/agents` and `.imperium/agents`, for the desktop app's Agents tab; listing is open to every client but a paired phone, saving and deleting are the user's own calls, `-32005` to any other caller (and to everyone on a server, where nobody makes grants), and a save is checked as a session would read the file and answers `saved: false` with the problems, writing nothing), see [06](06-extensibility.md#named-agents-implemented); 0.92 added the `USER_ONLY_SETTING` error (`-32013`), which `config.set` and a `null` unset answer for a setting only the user changes (and `workspaces.move` and a `models.set_config` that saves, which change such settings by other names) (see [05](05-tools-and-isolation.md)) when the caller is not the user's own process; 0.93 added the optional `slots_in_use` of the `local_model_waiting` session event (for the `slot` reason: how many of the model's slots calls hold, sent again when it changes while the call waits; absent for any other reason and from an older daemon, so a client that ignores it shows the reason alone), see [04](04-models-and-routing.md); 0.94 added `session.merge` (`SessionMergeParams`, `SessionMergeResult`, `MergeRepo`: applies a branch's file changes to the session it was branched from, three ways, nothing written on any conflict, a `merge` checkpoint of the source first; the user's own call in a session that reaches further than a plain one, `-32005` to anyone else, like `session.compare`), and the `merge` value of `SessionCheckpoint.kind` (the files just before a branch was merged in, rewound to like a `rewind` checkpoint), see [14](14-projects-and-automation.md#branching-and-comparison); 0.95 added the optional `PhonePairResult.spki_sha256` (the SHA-256 of the phone listener's certificate's SubjectPublicKeyInfo, lowercase hex: what a phone pins; it survives a certificate made again for age, new names or a damaged file and changes only with `new_certificate`, which now also makes a new key, or when the key file can no longer be read) and made that listener TLS 1.3 only; 0.96 added `mods.load_trusted` (`ModLoadTrustedParams`, `ModLoadTrustedResult`: the desktop app's load-time check of a trusted mod before it runs in the app's own window; the daemon checks the approval record and the folder's hash again and raises the operating system's prompt once per run for each mod and content; answered only to the installed desktop app, `permission denied` to anyone else, `-32010` with `terminal_grant` on a server; no generated TypeScript), the `commands` (`ModCommand`: command-palette commands from `contributes.commands`) and `sha256` (the approved content hash while the files still have it) fields of `mods.list` rows, and `commands` on `mods.inspect` results, see [06](06-extensibility.md#trusted-main-context-mods-implemented); 0.97 added `cloud.catalogue` (`CloudCatalogueParams`, `CloudCatalogueResult`, `CloudCatalogueModel`, `CloudModelPricing`, `CloudRoutePolicy`: the gateway's model list, cached in `<data>/cloud/catalogue.json`, fetched only while signed in, again when the picker opens and otherwise at most once an hour, never closer than two seconds apart, counted from the last attempt whether it worked or not, so a refusing gateway is not asked again inside the gap and the cached catalogue is answered stale with the reason; signed out it is empty and nothing is asked of the gateway; each entry carries its prices as strings with `A$` or `US$`, never a bare `$`, its context window, capabilities, the tags and tier a row would get, and the data policy of every provider route; answered to every client, a paired phone's read scope included) and `cloud.add_model` (`CloudAddModelParams`, `CloudAddModelResult`: writes the `[[models.catalog]]` row of a catalogue model, `location = "cloud"`, at the tier the user chose, with tags and context window from the daemon's own copy of the catalogue; answered only to the installed desktop app or a process of the user's own on the local socket, `-32005` to everyone else, so a paid model is reached only through a row the user made); 0.98 added `session.skills` (`SessionSkillsParams`, `SessionSkillsResult`, `SessionSkill`: the skills the user may invoke in a session as `/<skill>` or `/<plugin>:<skill>`, with each one's description and argument hint, for the composer's completion; a message that starts with one is sent with `session.send` as written and the daemon expands it; answered to every client), the optional `typed` of `SessionSendParams` (a person typed the message in one of their own clients; only then does the daemon expand a leading `/<skill>` or `/<command>` in a message to the root agent, and without it, the default, the text reaches the model as written, so a client that sends what its user types must set it) and `user_typed` of `QueuedMessage` (the same, kept with a queued message; absent when false), the optional `typed` of `SessionCompareParams` (the same for the message `session.compare` sends to each branch), and the optional `plugin_dirs` of `EvalOptions` (`imperium run --plugin-dir`: the plugin folders whose skills, and nothing else of them, an evaluation session has; an older daemon ignores it, so the CLI refuses one; CLI-only, no generated TypeScript), see [06](06-extensibility.md#invoking-skills-and-their-tool-limits-implemented); 0.99 added the Worktrees pane's methods `worktrees.list`, `worktrees.remove`, `worktrees.merge` and `worktrees.sync` (`WorktreesListParams`, `WorktreesListResult`, `WorktreeInfo`, `WorktreeOwner`, `WorktreesRemoveParams`, `WorktreesRemoveResult`, `WorktreesMergeParams`, `WorktreesMergeResult`, `WorktreesSyncParams`, `WorktreesSyncResult`: every git worktree of the repositories the environments use and removing, merging and syncing them; the user's own calls, `-32005` to anyone else), see [14](14-projects-and-automation.md#worktrees); 0.100 added the optional `kind` of a `session.skills` entry (`SessionSkillKind`: `skill`, or `mcp_prompt` for a prompt of a connected MCP server, named `mcp__<server>__<prompt>` with its declared arguments as the hint; like a skill, it is expanded only in a message the user typed), see [06](06-extensibility.md#mcp-prompts-as-slash-commands-implemented); 0.101 added `worktrees.location` (`WorktreesLocationParams`, `WorktreesLocationResult`, `LegacyWorktreeDir`: where new worktrees go for an environment with no override, from the daemon's one resolver, and the deprecated `sessions.worktree_dir` with its layer; `move_legacy` moves it into `[worktrees]` in the user's `config.toml` only; the user's own call, `-32005` to anyone else), see [14](14-projects-and-automation.md#worktrees); 0.102 added `HardwareInfo.budget_total_vram_bytes`/`budget_total_ram_bytes` and the runtime-overhead terms `overhead_base_bytes`/`overhead_bytes_per_token` on `HfVariant` and `LocalModelRow`, `models.hf_search`, `models.recommend`, `models.hf_card` and `models.remove` (`HfSearchParams`, `HfSearchResult`, `HfModelSummary`, `ModelRecommendParams`, `ModelRecommendResult`, `ModelRecommendation`, `HfCardParams`, `HfCardResult`, `ModelRemoveParams`, `ModelRemoveResult`: searching the Hugging Face Hub, ranking models to download for this machine, a repository's model card, and deleting a model the daemon downloaded, the last the user's own call), `files.list` (`FilesListParams`, `FilesListResult`, `FileEntry`, `FileEntryKind`: a folder of a session's roots, gated like `files.read`), the optional `download_dir_free_bytes` of `HardwareInfo`, and the optional KV-cache estimate of `HfVariant` and `LocalModelRow` (`kv_bytes`, `kv_context`, `kv_bytes_per_token` and `kv_window_bytes_per_token` as `KvBytesPerToken`, `kv_window`, `kv_estimate` as `KvEstimate`, `kv_reason`), see [04](04-models-and-routing.md#searching-recommending-and-model-cards-implemented);; 0.105 added `files.locate`, `files.list`'s `show_ignored` and the entries' `ignored` and `link_outside`; 0.103: 0.103 added the Ratio harness selection surface: `harnesses.list`, `harnesses.check` and `harnesses.source` (`HarnessesListResult`, `HarnessPackage`, `HarnessProfile`, `HarnessesCheckParams`, `HarnessesCheckResult`, `HarnessTestReport`, `HarnessesSourceResult`), `session.create` `harness`, `session.control` `set_harness` with `SessionControlResult.harness` and `previous_harness`, `SessionSummary.harness` (`HarnessInfo`) and `PromptPreview.harness` (`HarnessPromptPreview`, `--print-prompt --harness`), see [selecting a harness](03-agent-engine.md#ratio-harness-selection-implemented); 0.106 added `files.stat` (`FilesStatParams`, `FilesStatResult`, `FileStat`, `FileRef`), `files.baseline` (`FilesBaselineParams`, `FilesBaselineResult`, `BaselineSource`) and `FileContent`'s `hash`, `file_id`, `bom`, `eol`, `eol_majority`, `writable`, `write_refusal` and `needs` (`FileNeeds`), see the editable read under Files; 0.107 added `AgentSummary.harness` (the Ratio harness package a subagent runs) and `spawn_agent`'s `harness` and `budget`, and `session.agent_cancel` also cancels a harness subagent while it runs, see [subagents on a Ratio harness](03-agent-engine.md#subagents-on-a-ratio-harness-implemented-in-part); 0.108 added the `agent_rejected` session event (`task_id`, `kind` as `RejectionKind`, `count`, `threshold`) a subagent task emits for each counted rejection once the user has bound escalation, and `spawn_agent`'s `critiques`, see [escalation takeover](03-agent-engine.md#escalation-takeover-implemented-the-mechanism); 0.109 added the caller key, `session.create` `caller_key` with `SessionCreateResult.caller_key` and `session.respond` `caller_key`: the creator of a session allows that session's permission requests from any later connection, see [who may answer](05-tools-and-isolation.md#caller-keys); 0.110 added temporary environments, `EnvironmentInfo.temporary`, `environments.create` `temporary`, `environments.update` `temporary` (`false` only: keep it), `session.create` `temporary_environment` and `session.create` `release_on_idle` (with `session.control` `release_on_idle`: the daemon archives the session once it is idle after its connection ended): an environment the MCP harness makes for an agent's task, deleted by the daemon, its record only, when the last session in it is archived or deleted and at start when none is left, see [temporary environments](14-projects-and-automation.md#temporary-environments-implemented); 0.111 added `environments.request_folder` and `environments.request_memory` (`EnvironmentFolderRequest`, `EnvironmentMemoryRequest`, `EnvironmentAccessResult`, `AccessStatus`), the requests the MCP server makes to widen an environment, decided by the user's rules or approval, see [the environment methods](14-projects-and-automation.md#environments-implemented); 0.112 added the optional `after` of `SessionSubscribeParams` (history from that index on, so a reconnecting phone fetches only what is new); 0.113 to 0.115 are reserved by open pull requests; 0.116 added `RuntimeInstallParams.rollback` (`imperium runtime install --rollback`: roll the machine-wide llama.cpp back for every user) and the `machine` value of the `runtime.check_update` target (the machine-wide folder); 0.117 added the optional `workflow_pack_dir` of `EvalOptions` (`imperium run --workflow-pack-dir` selects one trusted local workflow pack for this evaluation only and requires a daemon that reads the field); 0.118 added the `scope_ejected` session event (`scope`, `fingerprint`), journalled at each task-scope ejection; clients older than this ignore it, see [03](03-agent-engine.md); 0.119 added the headless evaluation's throwaway sandbox surface: `EvalOptions.sandbox_options` (`EvalSandboxOptions`, `EvalSandboxEnv`: `--sandbox-apply`, `--sandbox-network`, `--sandbox-read`, `--sandbox-env`, `--sandbox-exclude`, `--sandbox-include-secret`, `--sandbox-max-copy-mb`, `--sandbox-disk-mb`) and the `EvalSandbox` report fields `backend_version`, `network`, `copy_bytes`, `copy_files`, `excluded`, `manifest_sha256`, `changes`, `refused`, `applied`, `conflicts`, `limited`, `error` (`EvalSandboxPath`, `EvalSandboxChange`, `EvalSandboxLimit`), with `EVAL_SANDBOX_RUN_PROTOCOL` and `runs_eval_sandboxes`; 0.120 added session modes: `session.create` `mode`, `session.control` `set_mode` with `SessionControlParams.mode`, `SessionControlResult.mode` and `previous_mode` (also set by `set_harness`), `SessionSummary.mode` and the `SessionMode` type (`chat` or `code`), see [session modes](03-agent-engine.md#session-modes-chat-and-code-implemented); 0.121 added `SessionSummary.isolation_notice` and `SessionCreateResult.isolation_notice`, the notice of a session whose commands run in `policy` because the OS sandbox is not available, see [the default tier](05-tools-and-isolation.md#the-default-tier); 0.122 added local user-only `session.prepare_envelope` (`SessionPrepareEnvelopeParams`/`SessionPrepareEnvelopeResult`) and optional `session.create` `permission_envelope_ref`, bound to the approved project directory; 0.123 added `files.write` (`FilesWriteParams`/`FilesWriteResult`, with `FILE_CONFLICT` `-32011` and `FILE_BUSY` `-32012`), `session.move` (`SessionMoveParams`/`SessionMoveResult`; `environment_id` `unsorted` for no project), `schedules.create`, `schedules.update`, `schedules.enable` and `schedules.delete` for [stored tasks](14-projects-and-automation.md#stored-tasks) with `ScheduleRow` `name`, `origin` and `task`, the `approval.withdrawn` notification (`id`, `reason`), sent when a bridged permission request is taken back unanswered, `permission_requested` `options` and `suggested_rules` with the answers `{"allow_always": {"rules": [...]}}`, `"allow_and_switch_mode"` and `{"deny": {"comment": "..."}}`, `session.create` `worktree_strict`, `EnvironmentAgent.start_error`, `ResourceSnapshot.units` and `watchdog_events`, and `LocalModelRow.context` may be `null` (a context length that was never read); 0.124 added `turn_completed` `no_file_changed`, set when the session's model is local and nothing that could write a file ran in the turn (the report a local subagent hands its parent then has `[engine: nothing that could write a file ran in this task]` at its head, after a `CONFIDENCE: LOW` line); 0.124 also added `harnesses.replay` (`HarnessesReplayParams`/`HarnessesReplayResult`), the evaluation options `subagent_harness` and the tape modes `lenient` and `full` with their result fields, `models.tune`, `models.tune_cancel`, `models.tune_status` and the `models.tune_progress` notification (`TuneRun`, `TunedModel`; [tuning a local model](04-models-and-routing.md#tuning-a-local-model-implemented)), and `local_search.status`, `local_search.install`, `local_search.update`, `local_search.use` and `local_search.remove` ([local search](05-tools-and-isolation.md#local-search-implemented)); 0.125 added `pool.pair_begin`, `pool.pair_accept`, `pool.peers` and `pool.revoke` (only in a build with the `pool` feature), `model` on a persistent agent, `now_unix_ms` on `pet.state` and `pet.list`, and the types of the redaction report; 0.126 added `scope.pin` and `scope.unpin` (`ScopePinParams`/`ScopePinResult`, [task scopes](03-agent-engine.md)), `default_notice` on `models.local` and the placement `gpu (experts in RAM)` on local model rows; 0.127 added `session_id` to `harnesses.check`, the declared `tools` of its result (`HarnessTool`), and `session_id` and `agent_id` on an approval request that stands for a call of a session; 0.128 added `effort_sent` on the evaluation result (the effort the model was really sent), and on `SessionSummary` and the `set_model` and `set_effort` answers of `session.control`, when it is not the one chosen, `limits` on `McpServerConfig` (on save, omitting it preserves the caps and null clears them), `recovery` on `LocalModelRow` and the `pause` model residency action; 0.129 added `stopped` on `turn_failed` (who stopped the turn: `user`, `timeout`, `disabled` or `other`); 0.130 added `lineage` and `turn` to the session event `agent_rejected`, the session events `critic_started`, `critic_verdict`, `escalation_takeover`, `escalation_handback`, `escalation_question` and `escalation_skipped`, and the type `EscalationReport` ([escalation takeover](03-agent-engine.md#escalation-takeover-implemented-the-mechanism)); 0.130 also added `session.bundle`, `session.bundle_read` and `session.bundle_remove`, the redaction option `keep` and the `id` of a redaction span ([session bundles](#session-bundles)), `pool.status`, `pool.worker.enable`, `pool.worker.pause` and `pool.worker.status` with the error code `-32014` (only in a build with the `pool` feature), and the `harness_authored` and `harness_approved` session events, a Ratio package a model wrote and the user's answer about its authority ([03](03-agent-engine.md#harnesses-a-model-writes-implemented-in-part)); 0.130 also added `reason` on `turn_failed` (`context_blocked`: nothing was sent, because what cannot give way does not fit the model's context window), and the `session.control` actions `cancel_turn` (end the running turn now, where `stop` holds it) and `recover_previous` and `recover_empty` (the user's choice for a session whose saved conversation cannot be read), and the value `balanced` of `moe_context_policy` ([04](04-models-and-routing.md)); 0.132 added `runtime.vllm_status`, `runtime.vllm_setup`, `runtime.vllm_remove` and the notification `runtime.vllm_progress`, `packs.list`, `packs.check`, `packs.diff`, `packs.accept` and `packs.reject` (each answers that it is not available in this build until it is implemented), the session event `question_delta`, `done_bytes` and `choice_reason` on `models.house`, and `oauth` and `needs_scope` on MCP servers; 0.132 also added `pool.relay.set`, `pool.relay.status` and `relay` on `pool.status`, the switch for the pool through the relay (only in a build with the `pool` feature, and not available until implemented); 0.132 also added `memory.forget`, which deletes a global memory entry and records it in the history); additive
- Unknown session events: a client ignores a `session.event` whose `type` it does not know, or whose fields it cannot read, and goes on with the next; a newer daemon adds event types under the same major version, and a client that stops on one breaks against it. `imperium chat` skips such an event (with `IMPERIUM_DEBUG` set it says so on standard error); the desktop app draws nothing for it.
  changes bump minor, breaking changes bump major and keep the previous major for one release.

Core method groups: `session.*`, `agent.*`, `task.*`, `model.*`, `runtime.*`, `tool.*`,
`mcp.*`, `plugin.*`, `policy.*`, `config.*`, `secret.*` (write-only), `telemetry.*`, `fs.*`.

## Rust workspace

| Crate                 | Responsibility                                                         |
| --------------------- | ---------------------------------------------------------------------- |
| `imperium-api`        | Shared types and traits: chat messages, tool specs, usage and pricing, the local-model and tool-provider interfaces, Markdown front matter, file pattern matching (implemented) |
| `imperium-client`     | The client of the daemon protocol, used by the CLI and the tests (implemented) |
| `imperium-ipc`        | Same-user local sockets: Unix domain socket, Windows named pipe (`unsafe` for the pipe's ACL and the pipe client's process handle); the replacement of a saved file by handle (Windows) and the copy of its access list (macOS) |
| `imperium-limits`     | Cap units for the processes Imperium starts: a Job Object per unit nested under session and total jobs (Windows), a cgroup v2 child of a delegated subtree or rlimits and a tree poll (Linux), a tree poll (macOS); the Linux launcher, and the code-mode worker's cgroup and watchdog; `unsafe` only in its Windows and macOS modules and the Linux inotify registration. Commands (foreground and background `run_command`, scheduled commands, environment runtimes) run in its units; the other spawn sites follow |
| `imperium-sandbox`    | The core of the throwaway sandbox for headless runs, with no OS backend yet and no caller: a run folder (workspace copy, empty home and temporary folder, lock and stale-run sweep), the link-safe workspace copy and its manifest, result extraction (changes, refusals, apply with conflict detection, unified diff), the workspace and read-grant checks, the clean environment, the disk cap's size poll, and the `Backend` trait; no `unsafe` |
| `imperium-phone-link` | The phone's link to a computer: the `Transport` trait, TLS 1.3 transports (`PinnedTls` trusts one SPKI SHA-256 and verifies the handshake signature; `SystemTls` uses the platform verifier for `*.ts.net`), device credentials, `system.handshake` with protocol-skew handling, reconnection with capped jittered backoff (network failures, timeouts and HTTP 408 or 429 are retried; any handshake-signature failure, other HTTP 4xx answers and refused tokens are not), pairing by Noise keys (the version 2 link and `NoiseTransport`; the pinned TLS transports also serve devices paired earlier for a token), and an in-memory fake transport; no daemon or Tauri dependency outside its tests. On Android the app must initialise `rustls-platform-verifier` through JNI (and ship its Kotlin component) before the first `SystemTls` connect, or the verifier panics (implemented) |
| `imperium-phone-harness` | Test binary, not shipped: a daemon state in a temporary data folder with a TLS phone listener, a printed pairing URI and one queued approval; exits 0 approved, 1 denied, 2 timed out, 3 when the harness itself fails (implemented) |
| `imperium-protocol`   | Wire types, method/event definitions, TS export                        |
| `imperium-engine`     | Agent engine library: sessions, agent loop, delegation, task graph, event bus |
| `imperium-models`     | Endpoint clients behind `ChatClient`, model registry, router, cost accounting |
| `imperium-local`      | GGUF discovery, hardware probe, memory planner, runtime packs, runtime supervision (llama.cpp, vLLM); carries out residency decisions, decides none on its own |
| `imperium-tools`      | Built-in tools: files, commands, isolation tiers; confines paths to a workspace and asks `imperium-policy` before it acts (implemented) |
| `imperium-web`        | Web search providers, page fetching, and a CDP browser (implemented)   |
| `imperium-mcp`        | MCP client (stdio, streamable HTTP; implemented) and the Imperium MCP server (`imperium mcp-serve`, the session-level [Claude harness](20-claude-harness.md) and its `--tools` bridge for Imperium's own tools) lives in `imperium-cli`; the engine side of the bridge is `imperium-engine`'s `bridge` module |
| `imperium-extensions` | Plugin, skill, hook, and slash-command loading; Claude Code plugin compatibility (implemented) |
| `imperium-workflow`   | Workflow packs, context retrieval, load manifests, documentation pointers (implemented) |
| `imperium-policy`     | What agents may do: permission rules and modes, the safety floor, agent profiles, and the layering of workflow packs (implemented); prompt assembly stays in `imperium-engine` |
| `imperium-memory`     | Global memory and environment `Memory.md`: entries, index, search, redaction, migration of older project memory (implemented) |
| `imperium-config`     | Layered config, schema validation, secret store (keychain, encrypted file, in-memory)  |
| `imperium-automation` | Schedule triggers (cron, interval, one-shot), missed runs, run history (implemented); project agents (planned) |
| `imperium-github`     | Failing pull request checks through `gh`, auto-fix worktrees, commit and push (implemented); `HttpGitHub`, a GraphQL and REST client pinned to `api.github.com` with a `Secret` token, scrubbed errors and rate-limit handling (implemented; the daemon's call sites use it and `pull_requests.*` reads its status) |
| `imperium-github-fake` | A fake GitHub API server for tests (dev-only: only `[dev-dependencies]` may name it, never in a release build) |
| `imperium-media`      | Image (OpenAI-compatible, ComfyUI), speech, and transcription tools (implemented) |
| `imperium-pets`       | Pixel Pets v3 packages and the behaviour arbiter (implemented); WASM behaviours run in the desktop's mod frames, not here ([16](16-pets.md)) |
| `imperium-pty`        | A shell on a pseudo terminal on all three OSes (`portable-pty`), a 1 MiB output ring and, on Linux, the per-terminal supervisor the daemon re-runs as its hidden `pty-supervisor` subcommand, and the Windows known-folder lookups (`known_folder`, its only `unsafe`); no daemon wiring yet |
| `imperium-core`       | The daemon (`imperium-core` binary, formerly `imperiumd`), also a library for tests |
| `imperium-cli`        | `imperium` binary: CLI and TUI client, `imperium mcp-serve` ([20](20-claude-harness.md)), and the headless `imperium run` for evaluations ([03](03-agent-engine.md#running-evals-through-the-harness-implemented)); source layout: `cli.rs` the top-level commands, `commands/<group>.rs` each group's subcommands and handler, `rpc.rs` the daemon connection |

Ratio, the agent-harness language, lives in its own repository,
[Ratio](https://github.com/Densetsu152637/Ratio); Imperium will depend on its engine and
implement the host side.

`imperium-api` depends on no other Imperium crate, and crates that only share vocabulary
depend on it rather than on each other: `imperium-tools`, `imperium-mcp`, `imperium-web`, and
`imperium-media` take `ToolSpec` from it instead of `imperium-models`; `imperium-config` takes
`Pricing`; `imperium-memory` takes the front-matter parser instead of `imperium-extensions`;
and `imperium-local` implements its `LocalModels` trait without depending on `imperium-engine`.
Likewise `imperium-web`, `imperium-media`, and `imperium-mcp` implement its `ToolProvider` trait,
so `imperium-engine` does not depend on `imperium-web` or `imperium-mcp` (it reaches `imperium-mcp` only
through `imperium-extensions`, for plugins' server definitions); the daemon builds the providers.
`imperium-engine` does depend on `imperium-media`, for the attachments it stages and describes. There is
no separate sandbox, telemetry or remote-transport crate: isolation tiers live in `imperium-tools`, usage
and cost are recorded by the engine and the daemon, and remote hosts are reached over an SSH tunnel.
The moved items are imported from `imperium-api` directly; no crate re-exports them at an old
path. `imperium-policy` depends on `imperium-api` and `imperium-workflow` (and on no other
Imperium crate, `imperium-config` included: it takes plain inputs); `imperium-tools`,
`imperium-engine`, `imperium-core`, `imperium-web` and `imperium-cli` depend on it, and so does
`imperium-config`, for which settings only the user changes.

Secrets go through the `SecretStore` trait in `imperium-config` (`load`, `store`, `delete`):
`KeychainSecrets` uses the OS keychain, `FileSecrets` keeps them in an encrypted file,
`AutoSecrets` uses the keychain and falls back to that file where there is none
([10](10-configuration.md#encrypted-file-fallback-implemented)), and `MemorySecrets` keeps them
in memory for tests (`DaemonState::new` uses it, so a test never writes to the user's keychain). The daemon builds one `Arc<dyn SecretStore>` at start and every key lookup
(endpoint and media keys, web search keys, MCP tokens, the Hugging Face token) reads through it;
environment variables such as `HF_TOKEN` still take precedence where they did before.

### Swappable implementations

Each replaceable subsystem is a trait with built-in implementations chosen by name, so a new
one is added without editing its callers:

| Seam | Trait | Built-ins | Chosen by |
| ---- | ----- | --------- | --------- |
| Secrets | `SecretStore` (`imperium-config`) | `AutoSecrets` (`KeychainSecrets`, `FileSecrets`), `MemorySecrets` | The daemon at start |
| Local runtimes | `RuntimeBackend` (`imperium-local`) | `LlamaCpp`, `Vllm` | First backend that accepts the model format and is available; `Supervisor::with_backends` sets the list |
| Web search | `SearchProvider` (`imperium-web`) | `Searxng`, `Brave`, `Tavily`, `Kagi`, `Exa` | `web.search` and `web.search_fallback` (tried in order) through `SearchProviders::register` / `build` |
| Image generation | `ImageGenerator` (`imperium-media`) | `OpenAiImages`, `ComfyUi` | `media.image.backend` through `ImageGenerators::register` / `build` |
| Local model leasing | `LocalModels` (`imperium-api`) | The `imperium-local` supervisor | The daemon at start |
| Local memory residency | `ResidencyPolicy` (`imperium-local::residency`) | `Standard` (the arbiter's rules), `CorePolicy` (`imperium-core::residency`) | The daemon's residency controller installs `CorePolicy` with `Supervisor::set_policy` |
| GitHub | `GitHub` (`imperium-github`) | `GhCli` (auto-fix today), `HttpGitHub` (the card) | The daemon at start |
| Model clients | `ChatClient` (`imperium-models`), with an optional `Tokenizer` | `OpenAiCompatible`, `LlamaCpp` | `endpoints.<id>.kind` (default `openai`) through `ChatClients::register` / `build`, given to each session as `SessionConfig::clients` |
| Agent tools beyond the agent's own | `ToolProvider` (`imperium-api`) | `WebTools` (`imperium-web`, with the browser), `MediaTools` (`imperium-media`), `McpTools` (`imperium-mcp`) | The daemon for each session, as `SessionConfig::tools` |

### Local memory residency

`imperium-core` owns every decision about which local models and KV caches are in memory
([04](04-models-and-routing.md#residency-controller-implemented)). Its
`ResidencyController` (`crates/imperium-core/src/residency/mod.rs`) runs one plan loop per local
runtime and is the policy calls consult; the `imperium-local` supervisor executes:

```text
            signals (slot freed, agent waiting, settings changed, every 15 s)
 supervisor ---------------------------------------------> ResidencyController (core)
     ^                                                        | plan(loaded, idle_unload_s)
     | execute(Action, Reason): Load, Unload, SaveSlot,       | refreshed_budget(probe)
     |   RestoreSlot, ResizePool, SetBudget                   | CorePolicy::decide (calls)
     +--------------------------------------------------------+
 every move --> Supervisor::moves --> model.residency (clients), model.swapped_out/in
```

The supervisor has no timer and spawns nothing that unloads; what it still does without being
told is what a call in flight needs (load its model, evict what the policy says, restore the
caller's saved context, restart a pool that must grow or a model the GPU rule moves once it
has drained), each reported with its reason.

Key dependencies (to confirm during phase 0): `tokio`, `axum` / `tokio-tungstenite`,
`serde`, `reqwest`, `rmcp` (official Rust MCP SDK), `chromiumoxide`, `keyring`, `sysinfo`,
`nvml-wrapper`, `russh`, `gguf` metadata parsing, `tracing` + `opentelemetry`.

## Repository layout

```text
Cargo.toml              Rust workspace
crates/                 Rust crates listed above
apps/desktop/           Tauri 2 shell (src-tauri/) and React app (src/, in feature folders)
pets/                   Bundled default pet packs
mods/                   Bundled UI mods (opt-in), such as imperium-nursery
packages/protocol/      Generated TypeScript protocol types
packages/mod-sdk/       UI mod SDK (@imperium/mod-sdk)
packages/client/        Daemon client shared by the desktop and phone apps (@imperium/client)
packages/ui/            Presentational components, markdown and style tokens shared by both (@imperium/ui)
examples/mods/          Example UI mods
runtimes/               Pinned runtime versions (llama.cpp ref, vLLM version)
policy/                 Bundled default policy pack (pinned snapshot)
scripts/                Check, build, and CI helper scripts
docs/                   These documents
```

JavaScript uses a pnpm workspace (`package.json`, `pnpm-workspace.yaml`, `pnpm-lock.yaml` at
the root). Python uses `uv` with a committed `uv.lock`.

## Data locations

Resolved with platform conventions (`directories` crate):

| Kind      | Linux                         | Windows                          | macOS                                     |
| --------- | ----------------------------- | -------------------------------- | ----------------------------------------- |
| Config    | `~/.config/imperium`          | `%APPDATA%\Imperium\config`      | `~/Library/Application Support/Imperium` |
| Data      | `~/.local/share/imperium`     | `%LOCALAPPDATA%\Imperium\data`   | `~/Library/Application Support/Imperium`  |
| Cache     | `~/.cache/imperium`           | `%LOCALAPPDATA%\Imperium\cache`  | `~/Library/Caches/Imperium`               |

Data holds the daemon's endpoint and lock files and, later, session transcripts (SQLite +
append-only JSONL), the cost ledger, installed plugins, runtime packs, and policy snapshots.
Setting `IMPERIUM_HOME` puts all three under one root as `config/`, `data/`, and `cache/`.

## Concurrency and failure

- **One process.** `imperium-core` hosts everything; model runtimes and sidecars are the only
  child processes.
- **Task per agent (implemented).** The daemon runs one multi-threaded Tokio runtime with a
  worker per core. Every agent (a session's root and each subagent) is its own task on it, so
  agents run in parallel across cores, a busy agent cannot block the transport, and an idle
  agent waiting on the model, the user, or its subagents uses no CPU. Agents in a session
  share state through `Arc` and short-held locks; the transport talks to sessions over
  channels.
- Within a session, each agent turn, tool call, and runtime request is a task with a
  cancellation token. Cancelling a parent cancels its subtree unless a child is marked
  `detached`.
- Runtime crashes surface as events; in-flight requests on that runtime fail with a retryable
  error and the router may re-route them.
- Session state is journaled before each model call, so a daemon restart resumes sessions at
  the last completed step.

## Redaction before sharing

Sharing a session goes through one redaction pass over its events, conversation, turn index,
subagent state and files ([session bundles](#session-bundles) use it). It replaces secrets
(every one the daemon can reach, and text with a credential's shape), credentials in URLs and
`Authorization` headers, this computer's folders (`~`, `<env>`, `<worktree>`, `<data>`,
`<config>`), the user's and computer's names and email addresses, and blocks of saved memories.
Personal details and memories can be kept. Events and messages keep their number and order.

A dry run reports how many replacements there were of each kind, where they were and up to 40
redacted characters on each side, never the text that was replaced. A stored secret shorter than
8 characters is not searched for, and the report names it. If a source of known secrets cannot be
read, nothing is shared. A secret the daemon does not know, with no recognisable shape, can still
get through. `imperium session export` does not use this pass: it is verbatim and warns instead.

Each finding has an id, the same for the same text anywhere in the session. A finding that only
looks like a secret (`heuristic`) can be kept by that id; naming a `certain` one fails the call.

### Importing a bundle

`session.import` (`imperium session import <file> [--searchable]`) stores a `.imperium-session`
file as a new, archived, read-only session. Only the user's own process may call it. The file is
checked in full before anything is written: its ZIP records and names (no links, no traversal or
reserved names, no two names that differ only in case), the manifest's list, sizes and hashes,
the format's major version, and a limit on what each entry and the whole may unpack to. Nothing
in the bundle sets a folder, environment, harness or permission mode. The session cannot be sent
to, unarchived or branched, is not resumed, and is left out of search unless `--searchable` was
given. Signatures are not checked yet: every import is labelled unsigned.

An imported session is read-only, but `session.branch` with an `environment_id`
(`imperium session fork <id> --environment <name>`) forks it. Only the user may. A new session is made as
`session.create` makes one, then the imported conversation is seeded into it: the fork's folders,
permission mode, model and harness come from the environment and the user's settings. Instructions,
loaded skills, plugins and tools, permission requests, questions, subagent events, tool calls nothing
answered and an unfinished last turn are left out. A point before the last compaction is refused.

A fork can also take the bundle's checkpoint packs, so it can be rewound to them. The user picks a
folder for each repository of the bundle (`checkpoint_repositories` on `session.branch`, a list in
repository order with `null` to skip; the CLI's `--checkpoint-repository`). Each must be the top
folder of a repository the fork works in. Every picked pack is checked before anything is written:
it may name only the source session's checkpoint refs, its prerequisites must be in the repository,
and it is unpacked with object checks into a scratch repository. It is then fetched into
`refs/imperium/imported/<bundle hash>/<n>`; HEAD, the index and the branches do not change. The
checkpoints appear as `rewind` checkpoints without a conversation. Deleting the fork deletes those
refs, unless another fork of the same bundle records them. A repository without a folder, and a
bundle without a pack, fork with a notice that rewinding is unavailable.

### Session bundles

`session.bundle` writes a session as one `.imperium-session` file to hand to someone else: a ZIP
with `manifest.json`, `journal.jsonl`, `conversation.json`, `turns.jsonl`, `agents/` and
`artefacts/`, all of it from the redaction pass. The manifest has the format version (1.0, or 1.1 when signed), the
session's id, title, times, environment name and models, the app version, the redaction counts and
the SHA-256 of every other file. It does not list the names of stored secrets too short to search
for; only the caller sees those.

- **Digests.** A task's `lineage`, a written harness's `closure_hash` (also where only a
  result names it), a task scope's `fingerprint` and an escalation profile's `hash` are unsalted digests of text the pass may redact, so guesses could be tested
  against them. The export holds a stand-in of the same length in their place, also where one is
  written in a sentence: the same wherever the digest was the same, salted anew for every export.
- **Preview first.** A call with `dry_run` returns the report and writes nothing. A call without it
  is refused (`-32602`) until the session, as it is now and with the same choices, was previewed.
- **Files.** Text files are redacted. A binary file is left out unless `include_binary` names it
  (by its own name or the one the preview shows for it); it is then read and shared whole, and one
  that holds a known secret refuses the bundle. A file is read only from the session's
  attachments or from inside one of its folders on this machine; any other is listed as left out.
  A name that is not a plain ASCII file name on every system becomes `artefact-<n>`.
- **Final scan.** The written archive is read back and every entry searched again for stored
  secrets and credentials before the file gets its name. A finding deletes it and fails the call.
- **Where it goes.** `<data>/exports/`, which agents' sandboxed commands cannot read. A bundle is
  deleted a day after it was written (looked for at start and every hour). It holds at most
  256 MiB before compression and 10,000 files, and the folder 4 GiB and 16 files; a full folder
  refuses a new bundle.
- **Fetching.** `session.bundle_read` returns up to 4 MiB of a bundle this daemon wrote, so a client
  of a remote daemon can copy it over its own connection, and `session.bundle_remove` deletes one.
- **Who may call.** All three are refused (`-32005`) to a paired phone, to a process an agent
  started and over loopback TCP. They are open to the user's own process on the local socket, to a
  token holder over the remote TLS listener, and to every token holder on a server, where an agent's
  command cannot be told from a person. A person's command over SSH is refused on a daemon that is
  not a server, as other calls of the user's own are.

`imperium session bundle <id>` shows the preview; `--yes` makes the bundle and `-o <file>` copies it
to a file here, also from a `--remote` daemon, checks its hash and deletes the daemon's copy.
Checkpoints are not part of a bundle.

- **Signing.** `sign: true` (`--sign`) adds `manifest.sig`, an Ed25519 signature over the exact bytes
  of `manifest.json`, and names the public key in `signer`. The manifest lists every other file, so
  the signature covers the whole bundle. The key is made on the first signing, is kept in the secret
  store as `imperium.signing` (a reserved name that no setting or `secrets.*` call can read) and is
  replaced in bundles like any stored secret. On a read-only store without it, signing fails with
  `-32010` and writes nothing.
- **Verifying.** An import refuses a signer without a signature, a signature without a signer and
  one that does not verify; a bundle with neither is unsigned. A signer's fingerprint is the SHA-256
  of its public key. `signing.pin` names a fingerprint (`signing.pins` lists them; both are the
  user's own calls) in `<data>/signing-pins.json`, which agents cannot write. Every surface says that
  a signature identifies who produced this; it does not make the content safe.

### Imperium Cloud account view

`cloud.usage` with `group_by: "account"` answers the balance, spend (UTC day, week from Monday,
month), cloud and local caps and data policy as daemon-formatted strings (`A$` or `US$`): one row
per value, `group` being `<name>\t<text>` and `charged_micro` the amount. It is cached for 30
seconds, answers the local caps with an `unavailable` row when the gateway cannot be reached, adds
a `gap` row when this computer's records of the month and the gateway's differ by more than 2%, and
is refused (`-32005`) to a paired phone.

#### Checkpoint packs

`include_checkpoints` adds the session's checkpoints as thin git bundles, one a repository
(`checkpoints.pack`, then `checkpoints-<n>.pack`), and `checkpoints.json`: for each included
checkpoint its number, repository index and prerequisite commit, and for each left-out one the
file and reason. Every recorded parent is a prerequisite, so no earlier history ships; a
repository without commits ships the whole tree.

- A checkpoint is left out whole when a file, a file's name or its commit message holds a secret,
  including one that only looks like a secret (it cannot be kept). One with a binary file (a NUL
  in the first 8 KiB, or not UTF-8) is left out unless its number is in `checkpoints`, and even
  then a known secret found in the bytes leaves it out.
- The preview lists each checkpoint and its files among `artefacts`, under `checkpoints/`, and
  says why there is no pack. The choice and the recorded checkpoints are part of what was
  previewed.
- The final scan reads each pack as written (`pack` in its table) with the wire snapshot's scan.
- A bundle holds at most 256 MiB, with a pack or without one. Importing a pack is not built
  yet, and the importer's size limit is still 256 MiB.

## Who may run a handed-over session

`imperium-core::handover` holds the ownership record of a session moved to another computer: the states
of both sides, the epoch that refuses older messages, tombstones, and the marker that tells a restored
data folder. A record that cannot be read freezes the session. A record is written and flushed before
the message that depends on it. While a session is not `here`, the daemon refuses every call that
adds to it, changes it or removes it (`handover.*` excepted), pull request wake-ups and the idle
archive. The marker's second copy is in the secret store and, when set, in `handover.marker_file`. A secret
store that keeps its files in the data folder does not count: a hand-over then needs
`handover.marker_file`. While a copy cannot be read, the check waits. When the copies differ at start, each session with a record waits until `handover.decide` `keep` (or
`all`) continues it as a branch. Starting a hand-over needs the cargo feature `handover`; the
transport between the computers is not built.

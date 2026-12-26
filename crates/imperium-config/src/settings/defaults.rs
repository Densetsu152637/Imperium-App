/// Built-in defaults: the first configuration layer.
pub(crate) const DEFAULTS: &str = r#"
[daemon]
# Port for the local WebSocket listener; 0 picks a free port at each start.
port = 0
# Also serve the daemon on a local socket (a Unix domain socket, or a Windows named pipe) that
# only your user can open. On by default: the `imperium` command needs it for evaluation runs
# (`imperium run --headless`) and the desktop app for plugin approvals; it also lets an SSH
# forward reach the daemon. The token is still required.
socket = true
# Run as a server (the container image sets it with IMPERIUM_DAEMON__SERVER=true, which no
# config.toml overrides): the desktop-only features (plugin approvals, turning auto-merge on,
# trust and prompt grants of mods) and the container tier are refused, and clients are told.
server = false
# Where the local socket's folder is, on Unix (unset: `<data>/ipc`). A folder you choose must
# already be yours, a real folder (not a link) and mode 0700, or the daemon refuses to start; it
# then also holds `endpoint.json`, which `imperium remote connect --server-dir` reads. The server
# image sets it (IMPERIUM_DAEMON__SOCKET_DIR). Read only from your own config.toml and the
# environment.
# socket_dir = "/run/imperium"

[secrets]
# Where secrets are kept: "auto" (the OS keychain, or the encrypted file where there is none) or
# "directory" (read-only files in `directory`, as Docker secrets are; every write is refused).
# Read only from your own config.toml and the environment (IMPERIUM_SECRETS__STORE), never from
# a project's files. The server image sets "directory".
store = "auto"
# The folder `store = "directory"` reads: the secret named `x` is the file `<directory>/x`.
directory = "/run/secrets"

[remote.tls]
# The remote TLS listener (docs/02-architecture.md#remote-tls-listener): serves JSON-RPC on
# `/rpc` over TLS 1.3 to clients holding the remote token. Off unless `listen` is set, such as
# "127.0.0.1:7443". Every key here is read only from your own config.toml and the environment.
# listen = "127.0.0.1:7443"
# Allows a `listen` address other computers can reach (the server image's compose override
# sets it, because the container's own interface is not the host's).
allow_non_loopback = false
# The secret holding the token clients present: at least 32 bytes, or the listener stays off.
token_secret = "imperium-remote-token"
# The secrets holding an operator's PEM certificate (chain) and key. Without both, the daemon
# makes a P-256 key and a self-signed certificate under `<data>/tls/` and keeps them.
cert_secret = "imperium-tls-cert"
key_secret = "imperium-tls-key"

[api.openai_compatible]
# Serve the local models (and the hosted ones listed in `expose`) to other tools as an
# OpenAI-compatible API on `bind`:`port`. Off by default.
enabled = false
# Port to listen on; 0 means none is chosen yet: a free one is picked and saved when the API is
# first enabled.
port = 0
# Address to listen on. Only loopback addresses are accepted unless `allow_lan` is true.
bind = "127.0.0.1"
# Most calls the API serves at once (running or queued behind a model); one more is refused
# with a 429 so a runaway client cannot pile up work.
max_concurrent = 4
# Allows a `bind` that is not loopback, which lets other machines on the network use the API
# with its token over plain HTTP. Risky: leave it off unless you know the network is trusted.
allow_lan = false
# Specs (`<endpoint>:<model>`) of hosted models that other tools may use with your keys and money.
# Local models need no entry; nothing hosted is served unless listed here.
expose = []

[policy]
# The root agent's personality: the id of a file in <config>/personalities/ or a workflow pack's
# personalities/ folder, such as luxion. "none" (or empty) turns personalities off. An id that
# is not found falls back to this default.
personality = "marcus_aurelius"
# Whether the workflow pack's voice-strength rules (personalities/voice.md) apply to the
# selected personality: "on" or "off".
voice_strength = "on"

[agents]
# Model calls an agent may make in one turn before it stops; 0 is no cap.
max_steps = 0
# Watch each turn for an agent going round in circles: the first detection tells it to change
# approach, the second ends the turn.
loop_detection = true
# How many times the same call (with the same result), cycle of calls, or reply must repeat.
loop_repeat_limit = 3
# How many recent calls the same-call check looks at.
loop_window = 12
# Sessions active within this many days continue after the daemon restarts.
resume_days = 7

[runtime.llamacpp]
# Runtime pack: auto, cpu, vulkan, cuda12, cuda13, rocm, or metal. custom_path overrides it.
backend = "auto"
# With no runtime installed and no custom_path, use a llama-server already on this machine (on
# PATH or in a llama.cpp build in the home folder) that starts and takes the flags Imperium passes.
find_existing = true
# With no usable llama-server (or only a CPU build on a machine with a GPU), offer llama.cpp's
# official build for this machine the first time a local model is needed. It is only offered:
# nothing is downloaded until you approve it (Local models, or `imperium runtime install`).
auto_install = true
# Updates of a llama-server installed by a package manager (winget, scoop, Chocolatey, Homebrew)
# when it is older than the llama.cpp release Imperium pins: off, ask (offer an Update button),
# or auto (run the package manager's upgrade while no model is loaded from it).
update_external = "ask"
# Look for a newer llama.cpp release once a day (a small request to GitHub, only while local
# models are on) and show "update available" in `imperium runtime status` and Local models.
# Nothing is downloaded by a check; `imperium runtime update` and the Update button ask first.
check_updates = true
# Use this user's own llama.cpp builds (in the data folder) before the machine-wide install. Off:
# a machine-wide build, once installed by an administrator, serves every account.
prefer_user_build = false
# Seconds a loaded model may sit unused before it is unloaded.
idle_unload_s = 60
# Most tokens one agent may use on a local model: "auto" (what the model was trained for, capped
# to what fits in free memory beside its weights) or a number of tokens (per-model override:
# [runtime.llamacpp.models."<id>"]). How much of it is reserved at once is initial_pool's.
context = "auto"
# Deprecated: with a fixed context and a numeric initial_pool, the starting KV pool is
# context x parallel (at most initial_pool).
# Slots (calls decoded at once; also written max_slots) are set by `slots` (default: the larger
# of 16 and parallel). They share one KV pool and reserve none of their own; no number of sessions is
# capped.
parallel = 2
# slots = 16
# Fixes the tokens of KV cache all slots of a model share, so it never grows (default: see
# initial_pool).
# pool_tokens = 65536
# The KV pool a model starts with when pool_tokens does not fix it: "auto" (Imperium chooses: a
# model that fits on the GPU starts with its full context window reserved; a mixture-of-experts
# model that does not fit starts with a working size and grows when a call needs more, which
# restarts it) or a number of tokens to start at and grow from the same way. A number always wins.
initial_pool = "auto"
# KV cache type of keys and values: f32, f16, bf16, q8_0, q4_0, q4_1, iq4_nl, q5_0, or q5_1.
cache_type = "f16"
# Flash attention: auto, on, or off.
flash_attn = "auto"
# Most tokens one local reply may generate before it is retried without a cap; 0 = no cap.
max_output_tokens = 8192
# Most tokens a local model may think in one call at medium effort; low is a quarter of it, high
# twice and max four times. At the limit its thinking is ended and the call is sent once more with
# thinking off, carrying what it worked out so far; 0 = no limit.
max_thinking_tokens = 4096
# System memory kept free for everything else when placing models.
ram_headroom_mb = 2048
# Host memory (MiB) for llama.cpp's prompt cache, which keeps the prompts of agents that lost
# their slot to another so they are restored instead of read again. It is capped to the memory
# left after the model and the models loaded beside it, counts against the budget, and 0 turns
# it off.
cache_ram_mb = 8192
# Disk (MiB) for the slots of models swapped out to make room for another, so an agent's context
# is restored instead of read again when its model comes back. Oldest files go first, starting
# with the session holding the most; 0 turns saving off.
swap_cache_mb = 8192
# Seconds a model with an agent mid-turn on it stays loaded before a model another agent has
# been waiting for may swap it out; a model nothing is waiting for can go at once.
min_residency_s = 30
# Swaps allowed per minute; beyond it, a call for a model that does not fit beside the loaded
# ones waits for the minute to move on, and routing sends new work to a hosted model. 0 turns
# swapping off: such a call fails at once.
max_swaps_per_min = 6
# Idle models are swapped out for a model that fits beside them only when it gets this many
# times the GPU memory alone; 1.0 swaps whenever it gets more, so subagents run fully on the GPU.
swap_gain = 2.0
# Re-plan each running llama.cpp model's GPU offload as VRAM frees up: a model started with some
# layers on the CPU restarts with more (or all) on the GPU once the room is there and its calls
# have drained. Never moves layers off the GPU; at most one upgrade per model per 5 minutes.
gpu_rebalance = true
# Longest a call waits for room or a slot on a local model before it fails.
max_wait_s = 600

[plugins.marketplaces.claude-plugins-official]
# Anthropic's official plugin marketplace (see docs/06-extensibility.md#plugin-marketplaces).
# Listed without any download; its clone is made on the first browse or refresh. The name is
# reserved for this source in every layer: turn it off with `enabled = false`, never repoint it.
source = "anthropics/claude-plugins-official"
"#;

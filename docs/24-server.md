# 24 — Running Imperium on a server

A server runs one Imperium daemon in containers, and you use it from the desktop app or the
command line on another computer. The stack is `deploy/server/docker-compose.yml` with opt-in
override files; [`deploy/server/README.md`](../deploy/server/README.md) lists them. This guide
covers setting it up, connecting to it, keeping it up to date and what it refuses to do.

You need a Linux host (x86-64 or arm64) with Docker and the Compose plugin. A GPU model also needs
the NVIDIA Container Toolkit.

## The image

Releases publish `ghcr.io/densetsu152637/imperium-server`. Its tags are `X.Y.Z` and `latest`
(stable), `X.Y.Z-beta.N` (pre-release), and `X.Y.<run>-experimental` and `experimental`. A
`staging-<version>` tag is not verified yet: do not run it. Each release also attaches a
`docker-compose.yml` pinned to the image's digest.

Check the signature before you run an image. A release is signed by the image workflow at its tag:

```sh
cosign verify ghcr.io/densetsu152637/imperium-server:X.Y.Z \
  --certificate-identity https://github.com/Densetsu152637/Imperium-App/.github/workflows/image.yml@refs/tags/vX.Y.Z \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

For an experimental image the identity ends in `@refs/heads/experimental` instead.

## Start the stack

Run these in the stack's folder (`deploy/server` of a checkout). No folder above it may be
writable by other users, because the daemon's socket folder is made inside it.

Put the settings Compose reads in a `.env` file there:

| Variable | Default | Sets |
| --- | --- | --- |
| `IMPERIUM_IMAGE_TAG` | `latest` | The image tag to run |
| `IMPERIUM_UID`, `IMPERIUM_GID` | `10001` | The account the daemon runs as. Set them to your own (`id -u`, `id -g`) for the SSH path and for secret files you create |
| `IMPERIUM_SOCKET_DIR` | `./run` | The host folder the daemon's socket is mounted in |
| `IMPERIUM_TLS_BIND` | `127.0.0.1` | With the TLS override, the host address port 7443 is published on |

Then start it and check that it is healthy:

```sh
docker compose up -d --wait
docker compose exec imperium imperium ping
```

The base file publishes no port. A one-shot `prepare` service hands the volumes to
`IMPERIUM_UID` before the daemon starts; the daemon itself runs on a read-only root filesystem with
no capabilities. Its configuration, data, cache, workspaces, models and home folder are named
volumes, so back those up.

Keep each project in a folder of its own under `/workspaces` (`/workspaces/my-project`). The daemon
keeps its environments' working folders there too, each named by the environment's id and holding its
memory: a session or environment on one of those, or on `/workspaces` itself, is refused, as is one on
the configuration or data folder. A project folder directly in `/workspaces` named `home`,
`unsorted` or with exactly twelve hexadecimal digits (`0123456789ab`) is refused too, because those
names are the daemon's own: give it another name.

## Secrets

Secrets are files that Docker mounts read-only under `/run/secrets`, never environment variables:
the image sets `secrets.store = "directory"`
([directory secrets](10-configuration.md#directory-secrets-implemented)). The daemon cannot write
one, so `imperium secret set` and every feature that would store a secret fail on a server. To
change a secret, replace its file and restart. `deploy/server/secrets/README.md` lists the files
and how to create them. A file must be readable by the daemon's account only.

## Connect to the server

There are two ways in. Both work from **Settings → Servers** in the desktop app
([desktop server connections](07-desktop-ui.md#desktop-server-connections)) and from the command
line.

### Over SSH

The daemon's socket is mounted in the stack's `run` folder. The client needs a Unix machine, an SSH
agent and a known host, and the SSH account must be `IMPERIUM_UID`. Nothing is published on the
network.

- **Desktop app:** **Settings → Servers**, connection type **SSH socket**, with the SSH
  destination and the absolute path of the host socket folder. Then **Test** and **Connect**.
- **Command line:** keep the forward running, and use its name in another terminal:

```sh
imperium remote connect user@server --socket --server-dir /srv/imperium/run --name home
imperium --remote home ping
```

### Over pinned TLS

This listener is off until you add both opt-ins: the TLS override file and a token. It is reachable
from other computers only if you also set `IMPERIUM_TLS_BIND` to a non-loopback address. Anyone
who holds the token controls the daemon, so keep it private and prefer a private network or VPN.

On the server, create the token and start the stack with the override:

```sh
(umask 077 && head -c 32 /dev/urandom | base64 | tr -d '\n' > secrets/imperium-remote-token)
docker compose -f docker-compose.yml -f docker-compose.tls.yml up -d --wait
docker compose -f docker-compose.yml -f docker-compose.tls.yml exec imperium imperium server info
```

`imperium server info` prints the pin of the server's key. The daemon makes a self-signed
certificate unless you mount your own (see the override file). A pin is never learned on first use,
so copy it from the server.

- **Desktop app:** **Settings → Servers**, connection type **Pinned TLS**, with the URL
  `wss://server:7443` and the pin. After you add it, its row shows the `imperium secret set`
  command that stores the token on this computer. Run it, then **Test** and **Connect**.
- **Command line:** `add` asks for the token without echoing it:

```sh
imperium remote add home wss://server:7443 --pin sha256/...
imperium --remote home ping
```

`imperium remote list` shows the saved remotes and `imperium remote remove home` forgets one.

## Models

The daemon reaches model servers as endpoints. Two override files add one beside it, on an internal
network with no route out; each needs a GPU and a model already in the `imperium-models` volume:

```sh
LLAMACPP_MODEL=model.gguf docker compose -f docker-compose.yml -f docker-compose.llamacpp.yml up -d
VLLM_MODEL=model-folder docker compose -f docker-compose.yml -f docker-compose.vllm.yml up -d
```

The daemon reaches these services as the endpoints `llama_server` and `vllm_server`, so a model is
named `llama_server:<model>` or `vllm_server:<model>`. The names `llamacpp`, `vllm` and `cursus` (and the earlier name of `cursus`) are
reserved for models the daemon runs itself.

`GPU_COUNT` (default 1) sets how many GPUs a service gets, and `VLLM_SHM_SIZE` (default `8gb`)
vLLM's shared memory. `docker-compose.gpu.yml` instead gives the daemon's own container a GPU, for
runtimes the daemon starts itself; it is not verified in CI.

## GitHub

The image sets `github.token_source = "secret"`. To let the daemon use GitHub, add a
`github.token` secret to a Compose override and mount it in the `imperium` service. Agents'
commands never receive it.

## What a server does differently

The image sets `IMPERIUM_DAEMON__SERVER=true`, which only removes capabilities
([server mode](02-architecture.md#server-mode-implemented)): for example there is no plugin
approval, no turning auto-merge on, no permanent session erasure from the app and no container
isolation tier. Agents' commands run under the Landlock OS sandbox. Never mount the Docker socket
into the stack.

## Update

Set `IMPERIUM_IMAGE_TAG` in `.env` (or take the new release's pinned `docker-compose.yml`), verify
the signature, then:

```sh
docker compose pull
docker compose up -d --wait
```

Name the same override files (`-f`) as when you started the stack, or set them once as
`COMPOSE_FILE` in `.env`. Stop the stack with `docker compose down`; adding `--volumes` also
deletes your data.

## Pairing a phone with the server

Set `phone.bind` (and `phone.allow_lan` for other computers) in the server's configuration file;
pairing is refused while the listener is off. Then, from the server's own shell (local or SSH):
`imperium server phone-pair [--qr]`, `phone-list` and `phone-unpair <id>`. A remote token, a
forwarded socket, a phone and a process an agent ran are refused, and the code is printed only to
a terminal. A paired phone has the usual scopes and no hand-over call.

## Taking a handed-over conversation

A build with the `handover` cargo feature can take a conversation from another of your computers.
It is off until the operator sets, in the server's configuration file (never over RPC),
`handover.accept = true` and `handover.marker_file`. Only a full remote token or a forwarded socket
can use it; a paired phone and a process an agent ran are refused. An uploaded bundle is checked
like an import and staged, and cannot run until it is activated; a staged copy expires after 24
hours. The session then runs in a workspace of its own with this server's default permissions.
`close` erases it only while frozen, with the hash of the current list of files that stay behind.

The operator settles records with `handover.decide` from the server's own shell (local or SSH):
`list`, `keep` (branch under a new id) and `erase`.

On your own computer, `imperium session continue-on <remote> <id>` shows what would leave, and
with `--yes` hands the session to a saved remote. Text is masked as in a shared bundle; project
files, permissions and allowances do not go. The session is read-only at home from then on. Run
the command again if it stopped half way: it finishes or starts over, and never leaves two owners.

`imperium session bring-back <id>` freezes the session there, appends what it did to the journal
here (only events of the conversation) and lets you use it here again. It then asks whether to
erase the other copy, after listing the files that stay there. If anything fails on the way, the
session goes on there.

A hand-over is refused when the server would read the conversation with a hosted model that has
not read it yet. Set `models.default` there to a local model, or to the model the session uses.

## Project files with a hand-over

Off by default. `handover.files = true` in your own config file, on both computers, lets a Git
project's files travel with a hand-over (`--files`, or the box in the desktop dialog). Do not switch
it on before this feature has had its own security review.

- Out: HEAD and the uncommitted and untracked files as a snapshot without history. Files that usually
  hold secrets, hold one, look as if they do, are binary, too large or lead out of the project stay
  behind, and the preview lists them. A folder without Git, or an older server, keeps the files here.
- There: they are unpacked into the session's own new workspace.
- Back: the commits made there, plus one for uncommitted work, become the branch
  `imperium/returned/<session>-<n>` on what was sent. Your folder, index and HEAD are not touched.
  What did not return is listed before the far copy is erased.
- Apply: `imperium session returned-files <id> --apply`, or the Review panel. It is a three-way
  merge; a conflict writes nothing, and a file that changed meanwhile is never overwritten.

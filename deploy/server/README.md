# Imperium server stack

Compose files that run the Imperium daemon as a long-lived server. The guide is
[docs/24-server.md](../../docs/24-server.md).

| File | Purpose |
| --- | --- |
| `docker-compose.yml` | The daemon and its one-shot `prepare` service. Publishes nothing |
| `docker-compose.tls.yml` | Opt-in: the pinned TLS listener on port 7443 |
| `docker-compose.llamacpp.yml`, `docker-compose.vllm.yml` | Opt-in: a model server beside the daemon (needs a GPU) |
| `docker-compose.gpu.yml` | Opt-in: a GPU for the daemon's own container |
| `docker-compose.ci.yml` | For the CI smoke test only |
| `Dockerfile`, `entrypoint.sh`, `prepare-volumes` | The image, built from the release archives |
| `check-compose.py` | Fails when a Compose file loosens the stack's safety rules |
| `pins.env` | Image pins the overrides carry |
| `secrets/` | Your Docker secret files; only its README is committed |

After you change a Compose file, run `python3 deploy/server/check-compose.py` (CI runs it too).

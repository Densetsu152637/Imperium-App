#!/usr/bin/env bash
# The server image's release smoke test, shared by ci.yml and image.yml:
#   smoke-server.sh <image tag> <archives folder>
# Starts the compose stack as an operator does, with a token made for the run, and checks that it is
# healthy, that `imperium ping` reaches it through an SSH forward and that a headless run completes.
# It starts sshd and adds an SSH key to this account, so it runs on a throwaway CI runner only.
set -euo pipefail

tag="$1" archives="$2"
if [ "${CI:-}" != true ]; then
  echo "::error::smoke-server.sh changes this account's SSH setup; it runs in CI only" >&2
  exit 1
fi
root="$(cd "$(dirname "$0")/../.." && pwd)"
archives="$(cd "$archives" && pwd)"
work="$(mktemp -d)"
case "$(uname -m)" in
  x86_64) platform=x64 ;;
  aarch64 | arm64) platform=arm64 ;;
  *) echo "::error::unsupported machine $(uname -m)" >&2; exit 1 ;;
esac

cd "$root/deploy/server"
export IMPERIUM_IMAGE_TAG="$tag"
export COMPOSE_FILE=docker-compose.yml:docker-compose.tls.yml:docker-compose.ci.yml
# The daemon runs as this account, so it can read the token and owns its socket folder.
IMPERIUM_UID="$(id -u)"
IMPERIUM_GID="$(id -g)"
export IMPERIUM_UID IMPERIUM_GID

tunnel="" model=""
cleanup() {
  local status=$?
  if [ -n "$tunnel" ]; then kill "$tunnel" 2> /dev/null || true; fi
  if [ -n "$model" ]; then kill "$model" 2> /dev/null || true; fi
  if [ -f secrets/imperium-remote-token ]; then
    if [ "$status" != 0 ]; then docker compose logs --tail 200 || true; fi
    docker compose down --volumes --remove-orphans || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

(umask 077 && head -c 32 /dev/urandom | base64 | tr -d '\n' > secrets/imperium-remote-token)
echo "::add-mask::$(cat secrets/imperium-remote-token)"

# 1. A healthy stack, on a read-only root.
docker compose up --detach --wait --wait-timeout 180
container="$(docker compose ps --quiet imperium)"
health="$(docker inspect --format '{{.State.Health.Status}}' "$container")"
if [ "$health" != healthy ]; then
  echo "::error::the server is $health, not healthy"
  exit 1
fi
if docker compose exec -T imperium touch /usr/x; then
  echo "::error::/usr is writable in the running server"
  exit 1
fi

# 2. `imperium ping` from a client that reaches the server's socket over SSH.
mkdir "$work/cli" "$work/client"
tar -xzf "$archives/imperium-linux-$platform.tar.gz" -C "$work/cli" --strip-components=1
if [ ! -x /usr/sbin/sshd ]; then
  sudo apt-get update
  sudo apt-get install -y --no-install-recommends openssh-server
fi
sudo systemctl start ssh
install -d -m 0700 "$HOME/.ssh"
if [ ! -f "$HOME/.ssh/id_ed25519" ]; then ssh-keygen -q -t ed25519 -N '' -f "$HOME/.ssh/id_ed25519"; fi
cat "$HOME/.ssh/id_ed25519.pub" >> "$HOME/.ssh/authorized_keys"
chmod 600 "$HOME/.ssh/authorized_keys"
ssh-keyscan localhost >> "$HOME/.ssh/known_hosts" 2> /dev/null
client=(env "IMPERIUM_HOME=$work/client" IMPERIUM_NO_DAEMON_SPAWN=1 "$work/cli/imperium")
"${client[@]}" remote connect "$(id -un)@localhost" --name smoke --socket \
  --server-dir "$root/deploy/server/run" &
tunnel=$!
pinged=false
for _ in $(seq 30); do
  if "${client[@]}" --remote smoke ping; then
    pinged=true
    break
  fi
  sleep 2
done
if [ "$pinged" != true ]; then
  echo "::error::imperium ping did not reach the server over SSH"
  exit 1
fi

# 3. A headless run against a stand-in model that only this runner and its containers reach.
network="$(docker inspect --format '{{range $name, $_ := .NetworkSettings.Networks}}{{$name}}{{end}}' "$container")"
gateway="$(docker network inspect --format '{{(index .IPAM.Config 0).Gateway}}' "$network")"
python3 -I "$root/scripts/ci/smoke-model.py" "$gateway" 18080 &
model=$!
sleep 2
docker compose exec -T imperium mkdir -p /workspaces/smoke
docker compose exec -T imperium imperium run --headless --json --sandbox none \
  --task 'Reply with the word OK.' --workspace /workspaces/smoke \
  --root-model "http://$gateway:18080/v1#smoke" --context-tokens 32768 > "$work/result.json" || {
  cat "$work/result.json"
  echo "::error::the headless run failed"
  exit 1
}
echo "The server is healthy, answered a ping over SSH and finished a headless run."

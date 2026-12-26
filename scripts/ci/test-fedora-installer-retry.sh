#!/usr/bin/env bash
# Exercise the Fedora branch of test-installer-path.sh with stubbed container commands.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/test-installer-path.sh"
INSTALLER_TEST_DIR="$(mktemp -d)"
export INSTALLER_TEST_DIR
trap 'rm -rf "$INSTALLER_TEST_DIR"' EXIT
touch "$INSTALLER_TEST_DIR/package.rpm"

docker() {
  bash -s
}
sleep() {
  :
}
rpm() {
  printf 'imperium'
}
env() {
  case "${*: -1}" in
    'echo "$PATH"') printf '/usr/bin\n' ;;
    'command -v imperium')
      [ -f "$INSTALLER_TEST_DIR/installed" ] || return 1
      printf '/usr/bin/imperium\n'
      ;;
    'imperium --version'|'imperium config '*) ;;
    *) printf 'unexpected new-shell command: %s\n' "${*: -1}" >&2; return 90 ;;
  esac
}
dnf() {
  case "$1" in
    install)
      [ "$*" = 'install -y -q --setopt=install_weak_deps=False /pkg.rpm' ] || return 91
      printf 'install\n' >> "$INSTALLER_TEST_DIR/attempts"
      if [ "$INSTALLER_TEST_SCENARIO" = bad-rpm ]; then
        printf 'Failed to open /pkg.rpm\n' >&2
        return 31
      fi
      if [ "$INSTALLER_TEST_SCENARIO" = local-cache-error ]; then
        printf '%s\n' 'Failed to download packages' \
          ' filesystem error: cannot append to package cache: Permission denied' >&2
        return 32
      fi
      if [ "$INSTALLER_TEST_SCENARIO" = metadata-cache-error ]; then
        printf '%s\n' 'Failed to download metadata (metalink: "https://example.test/metalink") for repository "fedora": Cannot open local cache: Permission denied' >&2
        return 32
      fi
      if [ "$INSTALLER_TEST_SCENARIO" = metadata-once ] && [ "$(wc -l < "$INSTALLER_TEST_DIR/attempts")" -eq 1 ]; then
        printf '%s\n' 'Failed to download metadata (metalink: "https://example.test/metalink") for repository "fedora": Cannot prepare internal mirrorlist: Curl error (7): Could not connect to server' >&2
        return 32
      fi
      if [[ "$INSTALLER_TEST_SCENARIO" = download-always ||
        ( "$INSTALLER_TEST_SCENARIO" = download-once && $(wc -l < "$INSTALLER_TEST_DIR/attempts") -eq 1 ) ]]; then
        printf '%s\n' 'Failed to download packages' ' Librepo error: Cannot download Packages/d/dependency.rpm: All mirrors were tried' >&2
        return 32
      fi
      touch "$INSTALLER_TEST_DIR/installed"
      ;;
    reinstall) [ -f "$INSTALLER_TEST_DIR/installed" ] ;;
    remove) rm -- "$INSTALLER_TEST_DIR/installed" ;;
    *) return 92 ;;
  esac
}
export -f docker sleep rpm env dnf

run_case() {
  local scenario="$1" expected_status="$2" expected_attempts="$3" expected_message="$4"
  local output status=0 attempts
  : > "$INSTALLER_TEST_DIR/attempts"
  output="$(INSTALLER_TEST_SCENARIO="$scenario" bash "$script" "$INSTALLER_TEST_DIR/package.rpm" 2>&1)" || status=$?
  attempts="$(wc -l < "$INSTALLER_TEST_DIR/attempts")"
  if [ "$status" -eq "$expected_status" ] && [ "$attempts" -eq "$expected_attempts" ] &&
    grep -Fq -- "$expected_message" <<<"$output"; then
    return
  fi
  printf 'Unexpected result for %s: status %s, %s install attempt(s)\n%s\n' "$scenario" "$status" "$attempts" "$output" >&2
  exit 1
}

run_case download-once 0 2 'installer PATH test passed'
run_case download-always 32 3 'repository download failed after 3 attempts'
run_case metadata-once 0 2 'installer PATH test passed'
run_case bad-rpm 31 1 'failed outside repository downloads'
run_case local-cache-error 32 1 'failed outside repository downloads'
run_case metadata-cache-error 32 1 'failed outside repository downloads'
printf 'Fedora installer retry tests passed\n'

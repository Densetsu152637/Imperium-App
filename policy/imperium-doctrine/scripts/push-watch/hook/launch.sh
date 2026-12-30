#!/bin/sh
# Push watch, watch-only. Git starts this through a hook defined in its configuration, before every push of a process
# that Claude started. It hands the push to judge.mjs, which writes one log line. It ends with 0 whatever happens, so a
# push never fails here, and it ends a judge that hangs.
limit_seconds=6

here=${0%/*}
node=
[ -r "$here/node-path" ] && IFS= read -r node < "$here/node-path"
[ -f "$node" ] || node=$(command -v node) || exit 0
[ -f "$here/judge.mjs" ] || exit 0

# Settings meant for the caller's own Node programs must not reach the judge; Git Bash must not rewrite its arguments.
unset NODE_OPTIONS NODE_PATH NODE_V8_COVERAGE
MSYS_NO_PATHCONV=1
MSYS2_ARG_CONV_EXCL='*'
export MSYS_NO_PATHCONV MSYS2_ARG_CONV_EXCL

# A background command loses standard input unless it is handed over by number.
exec 3<&0
"$node" "$here/judge.mjs" "$@" <&3 3<&- >/dev/null 2>&1 &
judge=$!
(
  cd / || exit 0
  trap 'kill "$nap" 2>/dev/null; exit 0' TERM
  sleep "$limit_seconds" &
  nap=$!
  wait "$nap"
  kill -9 "$judge"
) </dev/null >/dev/null 2>&1 3<&- &
watchdog=$!
wait "$judge"
kill "$watchdog" 2>/dev/null
wait "$watchdog"
exit 0

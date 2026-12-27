"""The command: `run [--json] [--latex]` on one request from standard input, or
`functions [--json]` or `status [--json]` (front side, no SymPy).

Exit statuses: 0 every calculation answered; 10 complete output with at least one failed; 2 a bad
command line or request, nothing calculated; 4 a protection is missing, nothing calculated. An
unhandled error ends Python with 1, and the output is written only once it is complete.

`--outer broker|seatbelt|bwrap` says which confinement the caller has built around this process.
It is a demand, not a permission: without it the command does not run.
"""

import os
import sys
import threading

from .output import dump, render
from .parent import watch
from .request import MAX_BYTES, RequestError, parse_request
from .runner import (
    BROKER,
    SinglePools,
    broker_is_set,
    check_locks,
    run_batch,
    single_use_pools,
    standalone_spawner,
)
from .schemas import FUNCTION_SCHEMAS

ANSWERED = 0
BAD_REQUEST = 2
UNPROTECTED = 4
SOME_FAILED = 10
READ_SECONDS = 10  # for the whole request on standard input
USAGE = (
    "usage: python -m imperium_cas run [--json] [--latex] [--outer NAME] < request.json"
    " | status [--json] [--outer NAME] | functions [--json]"
)
OPTIONS = {"run": ("--json", "--latex"), "status": ("--json",), "functions": ("--json",)}
SYSTEM = "linux" if sys.platform.startswith("linux") else sys.platform
# The one `--outer` value each system knows.
OUTER = {"linux": "bwrap", "darwin": "seatbelt", "win32": "broker"}


def arguments(argv: list[str]) -> tuple[str, set[str], str | None] | None:
    if not argv or argv[0] not in OPTIONS:
        return None
    command, flags, outer = argv[0], argv[1:], None
    if command != "functions" and "--outer" in flags:
        at = flags.index("--outer")
        if flags[at + 1 : at + 2] != [OUTER.get(SYSTEM)]:
            return None
        outer = flags[at + 1]
        flags = flags[:at] + flags[at + 2 :]
    if len(set(flags)) != len(flags) or not set(flags) <= set(OPTIONS[command]):
        return None
    return command, set(flags), outer


def listing(as_json: bool) -> str:
    if as_json:
        found = [{"name": name, **entry} for name, entry in FUNCTION_SCHEMAS.items()]
        return dump({"schema": "cas-functions/1", "functions": found}) + "\n"
    lines = []
    for name, entry in FUNCTION_SCHEMAS.items():
        schema = entry["input_schema"]
        required = schema["required"]
        optional = [key for key in schema["properties"] if key not in required]
        lines.append(
            f"{name}({', '.join(required)}) [{', '.join(optional)}]: {entry['description']}"
        )
    return "\n".join(lines) + "\n"


def unprotected(missing) -> tuple[int, str, str]:
    names = ", ".join(sorted(missing))
    return UNPROTECTED, "", f"unprotected: missing {names}; nothing was calculated\n"


def status(make_pool, confinement: str, outer: str | None, as_json: bool) -> tuple[int, str, str]:
    """Each protection of this system, on or missing, from one real worker."""
    reply, locks = check_locks(make_pool)
    required = make_pool.required if isinstance(make_pool, SinglePools) else sorted(locks)
    found = {name: locks.get(name) is True for name in required}
    if SYSTEM == "linux":
        found["front landlock"] = confinement == "landlock"
    found["a worker answers"] = reply.get("ok") is True
    missing = [name for name, on in found.items() if not on]
    result = UNPROTECTED if missing else ANSWERED
    if as_json:
        report = {"schema": "cas-status/1", "protections": found, "missing": missing}
        return result, dump({**report, "outer": outer or "none"}) + "\n", ""
    lines = [f"{name}: {'on' if on else 'MISSING'}" for name, on in found.items()]
    lines.append(f"outer: {outer or 'none'}")
    return result, "\n".join(lines) + "\n", ""


def execute(
    argv: list[str], read, confinement: str, make_pool=None, **batch
) -> tuple[int, str, str]:
    """`(status, stdout, stderr)`. `read()` gives the request's bytes; `make_pool` and `batch`
    (`call_seconds`, `workers`) replace the production workers and limits in tests."""
    parsed = arguments(argv)
    if parsed is None:
        return BAD_REQUEST, "", USAGE + "\n"
    command, flags, outer = parsed
    if command == "functions":
        return ANSWERED, listing("--json" in flags), ""
    if broker_is_set() and outer != "broker":
        return BAD_REQUEST, "", f"{BROKER} is set: the caller must say --outer broker\n"
    if outer == "broker" and not broker_is_set():
        return unprotected([BROKER])
    if command == "run" and SYSTEM == "linux" and confinement != "landlock":
        return unprotected(["front landlock"])  # before the request is read
    pools = make_pool or single_use_pools(standalone_spawner(outer))
    if command == "status":
        return status(pools, confinement, outer, "--json" in flags)
    try:
        calculations = parse_request(read())
    except RequestError as exc:
        return BAD_REQUEST, "", f"{exc}\n"
    replies = run_batch(calculations, pools, **batch)
    missing = {name for reply in replies for name in reply.get("missing", [])}
    if any(reply.get("unstarted") for reply in replies):
        missing.add("a broker that starts workers" if outer == "broker" else "a worker that starts")
    if missing:
        return unprotected(missing)
    out, failed = render(
        calculations,
        replies,
        {
            "landlock": confinement,
            "workers": "one for each calculation",
            "locks": pools.required if isinstance(pools, SinglePools) else [],
            "outer": outer or "none",
        },
        as_json="--json" in flags,
        latex="--latex" in flags,
    )
    return SOME_FAILED if failed else ANSWERED, out, ""


def read_input(descriptor: int = 0, seconds: float = READ_SECONDS) -> bytes:
    """The request: up to one byte over the limit, and only if it ends within `seconds`."""
    done: list[bytes] = []

    def read() -> None:
        data = bytearray()
        while len(data) <= MAX_BYTES:
            chunk = os.read(descriptor, 65536)  # no buffer: nothing to lock at exit
            if not chunk:
                break
            data += chunk
        done.append(bytes(data[: MAX_BYTES + 1]))

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    reader.join(seconds)
    if not done:
        raise RequestError("standard input did not end in time")
    return done[0]


def main(argv: list[str], confinement: str) -> int:
    watch()
    result, out, err = execute(argv, read_input, confinement)
    sys.stderr.write(err)
    sys.stdout.buffer.write(out.encode("utf-8", "backslashreplace"))
    sys.stdout.buffer.flush()
    return result

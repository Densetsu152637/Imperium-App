"""Runs the calculations of one request, each in a fresh worker (front side, no SymPy).

At most `WORKERS` run at once (fewer cores: that many), and the whole call ends after
`CALL_SECONDS`. A calculation that had not started by then is `not_run`; one that was running
and had its own time left is `call_ended`; one that used up its own allowance is `limit`.
"""

import os
import sys
import time
from concurrent.futures import ThreadPoolExecutor

from .pool import (
    REQUIRED,
    BrokerSpawner,
    Limits,
    Pool,
    PosixSpawner,
    Spawner,
    WindowsSpawner,
    error,
    required_of,
)

CALL_SECONDS = 100.0
WORKERS = 4
# The only variable a worker gets, and only on Windows, where Python's own start may need it.
PASSED_ON = ("SYSTEMROOT",)
BROKER = "IMPERIUM_CAS_BROKER"


# Under the broker (Windows) the server's job allows three processes: the front and two workers.
# A third worker would not start, and the whole call would report a missing protection.
BROKER_WORKERS = 2


def worker_count() -> int:
    limit = BROKER_WORKERS if broker_is_set() else WORKERS
    return max(1, min(limit, os.cpu_count() or 1))


def broker_is_set() -> bool:
    return BROKER in os.environ


def standalone_spawner(outer: str | None = None) -> Spawner:
    """Without `--outer`: an empty environment (Unix), or the front's own Job Objects (Windows).
    `--outer` says which confinement the caller has already built around the front."""
    if outer == "broker":
        return BrokerSpawner()
    if outer == "seatbelt":  # no second sandbox inside one: the probe must still be denied
        return PosixSpawner(required=REQUIRED["darwin"] - {"seatbelt"})
    if sys.platform != "win32":
        return PosixSpawner()
    return WindowsSpawner(env={name: os.environ[name] for name in PASSED_ON if name in os.environ})


class SinglePools:
    """A pool for each calculation, which starts one worker and no spare."""

    def __init__(self, spawner: Spawner, limits: Limits | None = None):
        self.spawner = spawner
        self.limits = limits
        self.required = sorted(required_of(spawner))

    def __call__(self, calculation: dict) -> Pool:
        return Pool(self.spawner, self.limits, spare=False)


def single_use_pools(spawner: Spawner, limits: Limits | None = None) -> SinglePools:
    return SinglePools(spawner, limits)


def check_locks(make_pool) -> tuple[dict, dict]:
    """One trivial calculation: its reply and the locks its worker reported."""
    calculation = {"id": "status", "function": "simplify", "args": {"expression": "1"}}
    pool = make_pool(calculation)
    try:
        reply = pool.call({"tool": calculation["function"], "args": calculation["args"]})
    finally:
        pool.close()
    locks = (pool.last_ready or {}).get("locks")
    return reply, locks if isinstance(locks, dict) else {}


def run_batch(
    calculations: list[dict],
    make_pool,
    call_seconds: float = CALL_SECONDS,
    workers: int | None = None,
) -> list[dict]:
    """The reply to each calculation, in the order of the request."""
    ends = time.monotonic() + call_seconds

    def one(calculation: dict) -> dict:
        started = time.monotonic()
        if started >= ends:
            return error("not_run", "never started, the call's time ran out; send it again")
        pool = make_pool(calculation)
        try:
            request = {"tool": calculation["function"], "args": calculation["args"]}
            reply = pool.call(request, received=started, ends=ends)
        finally:
            pool.close()
        cut_short = ends < started + pool.limits.wall_seconds
        if cut_short and reply.get("limit") == "wall clock":
            return error(
                "call_ended", "the call's time ran out while this ran; send it again alone"
            )
        return reply

    with ThreadPoolExecutor(workers or worker_count()) as threads:
        return list(threads.map(one, calculations))

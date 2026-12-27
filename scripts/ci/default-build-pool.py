#!/usr/bin/env python3
"""A daemon built with default features has no machine pool.

The crate's own tests always compile the `pool` feature, so the default build is asked from outside:
every `pool.*` call must answer "not available in this build", and the daemon must listen on its
loopback port alone and make no `<data>/pool`. Linux only (it reads /proc).
Set IMPERIUM_CORE to the binary (default target/debug/imperium-core).
"""

from __future__ import annotations

import base64
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

METHODS = Path(__file__).resolve().parents[2] / "crates/imperium-protocol/snapshots/methods.txt"
ANSWER = "is not available in this build"
METHOD_NOT_FOUND = -32601
LISTENING = "0A"
TEXT, PING = 1, 9


class Failed(Exception):
    """The daemon did not do what a default build must."""


def check(holds: bool, otherwise: str) -> None:
    """Fails with `otherwise` unless `holds`."""
    if not holds:
        raise Failed(otherwise)


class Client:
    """JSON-RPC over the daemon's local socket, where its user-only calls are answered."""

    def __init__(self, url: str, path: str, token: str) -> None:
        address = urlsplit(url)
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.settimeout(60)
        self.socket.connect(path)
        self.incoming = self.socket.makefile("rb")
        self.last_id = 0
        key = base64.b64encode(os.urandom(16)).decode()
        self.socket.sendall(
            (
                f"GET {address.path} HTTP/1.1\r\nHost: {address.netloc}\r\n"
                "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
                f"Sec-WebSocket-Key: {key}\r\nAuthorization: Bearer {token}\r\n\r\n"
            ).encode()
        )
        status = self.incoming.readline().decode()
        check(" 101 " in status, f"the daemon refused the WebSocket: {status!r}")
        while self.incoming.readline().strip():
            pass

    def exactly(self, count: int) -> bytes:
        """The next `count` bytes."""
        data = self.incoming.read(count)
        check(len(data) == count, "the daemon closed the connection")
        return data

    def send(self, text: str) -> None:
        """One masked text frame."""
        data, mask = text.encode(), os.urandom(4)
        # 0xFE: masked, with the length in the next two bytes.
        header = bytes([0x80 | TEXT, 0xFE]) + struct.pack(">H", len(data)) if len(data) > 125 else bytes(
            [0x80 | TEXT, 0x80 | len(data)]
        )
        self.socket.sendall(header + mask + bytes(byte ^ mask[at % 4] for at, byte in enumerate(data)))

    def message(self) -> Any:
        """The next message; the daemon sends each in one frame."""
        while True:
            first, length = self.exactly(2)
            if length == 126:
                (length,) = struct.unpack(">H", self.exactly(2))
            elif length == 127:
                (length,) = struct.unpack(">Q", self.exactly(8))
            data = self.exactly(length)
            if first == 0x80 | TEXT:
                return json.loads(data)
            check(first == 0x80 | PING, f"an unexpected frame: {first:#x}")

    def call(self, method: str, params: dict[str, Any]) -> Any:
        """The whole answer to `method`."""
        self.last_id += 1
        self.send(json.dumps({"jsonrpc": "2.0", "id": self.last_id, "method": method, "params": params}))
        while True:
            message = self.message()
            if message.get("id") == self.last_id:
                return message


def listening_ports(pid: int) -> list[int]:
    """The port of every TCP listener the process holds."""
    held = set()
    for entry in Path(f"/proc/{pid}/fd").iterdir():
        try:
            held.add(os.readlink(entry))
        except FileNotFoundError:
            continue
    ports = []
    for table in ("tcp", "tcp6"):
        for row in Path(f"/proc/{pid}/net/{table}").read_text().splitlines()[1:]:
            columns = row.split()
            if columns[3] == LISTENING and f"socket:[{columns[9]}]" in held:
                ports.append(int(columns[1].rsplit(":", 1)[1], 16))
    return sorted(ports)


def endpoint(daemon: subprocess.Popen[bytes], file: Path) -> dict[str, Any]:
    """What the daemon says of itself once it listens."""
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        check(daemon.poll() is None, f"the daemon ended with {daemon.returncode}")
        try:
            return json.loads(file.read_text())
        except (FileNotFoundError, json.JSONDecodeError):
            time.sleep(0.2)
    raise Failed("the daemon never wrote daemon.json")


def ask(daemon: subprocess.Popen[bytes], data: Path) -> int:
    """Runs the checks; returns how many methods were asked."""
    methods = [
        line.removeprefix("method ")
        for line in METHODS.read_text().splitlines()
        if line.startswith("method pool.")
    ]
    check("pool.worker.enable" in methods, f"methods.txt names no worker mode: {methods}")
    where = endpoint(daemon, data / "daemon.json")
    normal = [urlsplit(where["url"]).port]
    # `pool.audit` and `pool.dispatch_decide` are refused over loopback before the build is asked.
    check(bool(where.get("socket")), "daemon.json names no local socket")
    client = Client(where["url"], where["socket"], where["token"])
    hello = client.call(
        "system.handshake",
        {"client": {"name": "default-build-pool", "version": "0"}, "protocol": where["protocol"]},
    )
    check("result" in hello, f"the handshake failed: {hello}")
    for method in methods:
        error = client.call(method, {"enabled": True}).get("error") or {}
        check(
            error.get("code") == METHOD_NOT_FOUND and error.get("message", "").endswith(ANSWER),
            f"{method} answered {error}",
        )
    # A listener would open in the background.
    for _ in range(20):
        ports = listening_ports(where["pid"])
        check(ports == normal, f"the daemon listens on {ports}, not on {normal} alone")
        time.sleep(0.1)
    check(not (data / "pool").exists(), "the daemon made <data>/pool")
    return len(methods)


def main() -> int:
    """Starts the daemon in a home of its own and asks it."""
    binary = Path(os.environ.get("IMPERIUM_CORE", "target/debug/imperium-core")).resolve()
    with tempfile.TemporaryDirectory() as home:
        log = Path(home) / "daemon.log"
        environment = {**os.environ, "IMPERIUM_HOME": home}
        with log.open("wb") as out:
            daemon = subprocess.Popen([binary], env=environment, stdout=out, stderr=subprocess.STDOUT)
        try:
            asked = ask(daemon, Path(home) / "data")
        except (Failed, OSError) as error:
            print(f"FAIL {error}\n{log.read_text(errors='replace')}", file=sys.stderr)
            return 1
        finally:
            daemon.terminate()
            try:
                daemon.wait(timeout=30)
            except subprocess.TimeoutExpired:
                daemon.kill()
                daemon.wait()
    print(f"{asked} pool.* calls answered 'not available in this build'; no pool listener or folder")
    return 0


if __name__ == "__main__":
    sys.exit(main())

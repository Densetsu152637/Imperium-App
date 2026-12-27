"""One `files.write` from a process an agent ran, for editor.py: it carries the daemon's spawn mark
(IMPERIUM_SPAWNED_BY_DAEMON, set by the caller) and speaks to the daemon's local socket itself.

Arguments: the protocol's major and minor version. Standard input: a JSON object with `socket`,
`token` and `params`. Prints the daemon's two answers, to the handshake and to the write, as a JSON
list. The token is never printed.
"""

from __future__ import annotations

import base64
import json
import os
import socket
import sys
from typing import Any, BinaryIO, Dict


def send(stream: socket.socket, message: Dict[str, Any]) -> None:
    """One masked WebSocket text frame."""
    body = json.dumps(message).encode()
    size = len(body)
    if size < 126:
        head = bytes([0x81, 0x80 | size])
    else:
        head = bytes([0x81, 0x80 | 126]) + size.to_bytes(2, "big")
    mask = os.urandom(4)
    stream.sendall(head + mask + bytes(byte ^ mask[i % 4] for i, byte in enumerate(body)))


def receive(reader: BinaryIO, wanted: int) -> Dict[str, Any]:
    """The answer to request `wanted`; notifications and pings are passed over."""
    while True:
        first, second = reader.read(2)
        size = second & 0x7F
        if size >= 126:
            size = int.from_bytes(reader.read(2 if size == 126 else 8), "big")
        body = reader.read(size)
        if first & 0x0F == 0x8:
            raise SystemExit("the daemon closed the connection")
        if first & 0x0F == 0x1:
            message = json.loads(body)
            if message.get("id") == wanted:
                return message


def main() -> None:
    """Handshakes, tries the write and prints both answers."""
    major, minor = (int(part) for part in sys.argv[1:3])
    told = json.load(sys.stdin)
    stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    stream.settimeout(60)
    stream.connect(told["socket"])
    key = base64.b64encode(os.urandom(16)).decode()
    stream.sendall(
        (
            "GET /rpc HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
            f"Authorization: Bearer {told['token']}\r\n\r\n"
        ).encode()
    )
    reader = stream.makefile("rb")
    status = reader.readline()
    if b" 101 " not in status:
        raise SystemExit(f"the daemon refused the upgrade: {status!r}")
    while reader.readline() not in (b"\r\n", b""):
        pass
    client = {"name": "marked-write", "version": "0"}
    send(
        stream,
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "system.handshake",
            "params": {"client": client, "protocol": {"major": major, "minor": minor}},
        },
    )
    hello = receive(reader, 1)
    send(stream, {"jsonrpc": "2.0", "id": 2, "method": "files.write", "params": told["params"]})
    print(json.dumps([hello, receive(reader, 2)]))


if __name__ == "__main__":
    main()

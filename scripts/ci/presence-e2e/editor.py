"""The editor, end to end, run by panes.py after the terminals on the same daemon and project.

The save relay (docs/07-desktop-ui.md#file-save-relay) refuses the app under WebDriver, so a save is
made by the release app started without a driver (normal_start.py): the Files panel opens a file, real
keys type into it and save it, and the file on disk must hold what was typed. A process carrying the
daemon's spawn mark (marked_write.py) then tries `files.write` itself and must change nothing. The mod
frame's and the Preview page's attempts are panes.py's ATTEMPTS, checked by normal_start.py.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict

import drive
import normal_start
from drive import check, log, scenario

# The refusal of a call the daemon does not let this client make.
FORBIDDEN = -32005
MARKER = "// saved-by-the-editor;"


def endpoint() -> Dict[str, Any]:
    """What the daemon wrote about itself: its token and local socket."""
    return json.loads((drive.HOME / "data/daemon.json").read_text())


def new_file_params(session: str, path: str) -> Dict[str, Any]:
    """`files.write` of a new file: it needs nothing read first, so only a gate can refuse it."""
    return {
        "session_id": session,
        "root": 0,
        "path": path,
        "base": None,
        "create": True,
        "text": "written\n",
        "encoding": "utf8",
        "bom": False,
    }


def protocol_version() -> "tuple[str, str]":
    """The protocol version of the checkout under test."""
    source = (drive.ROOT / "crates/imperium-protocol/src/lib.rs").read_text()
    found = re.search(r"PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion \{\s*major: (\d+),\s*minor: (\d+),", source)
    check(found is not None, "the protocol version was not found")
    return found[1], found[2]


def run(project: Path, session: str) -> None:
    """Runs the editor's scenarios. `project` holds src/lib.rs, a root of `session`."""
    target = project / "src/lib.rs"

    def save() -> None:
        """Opens the file, types a first line and saves it with the keyboard."""
        with normal_start.started("app-editor"):
            normal_start.click(normal_start.named("Find a file"))
            normal_start.xdotool("type", "--delay", "40", "lib.rs")
            normal_start.named("Matching files")
            normal_start.xdotool("key", "Return")
            normal_start.click(normal_start.named("Contents of lib.rs"))
            normal_start.xdotool("key", "ctrl+Home")
            normal_start.xdotool("type", "--delay", "40", MARKER)
            normal_start.xdotool("key", "Return", "ctrl+s")
            normal_start.wait_for(
                "the saved file", lambda: target.read_text().startswith(MARKER + "\n")
            )
            check("// the twelfth line" in target.read_text(), "the rest of the file was lost")

    def spawn_marked() -> None:
        """A process an agent ran cannot save a file, even with the daemon's token."""
        told = endpoint()
        request = {
            "socket": told["socket"],
            "token": told["token"],
            "params": new_file_params(session, "written-by-an-agent.txt"),
        }
        done = subprocess.run(
            [sys.executable, str(Path(__file__).with_name("marked_write.py")), *protocol_version()],
            input=json.dumps(request),
            env={**drive.env(), "IMPERIUM_SPAWNED_BY_DAEMON": "1"},
            capture_output=True,
            text=True,
            timeout=120,
        )
        check(done.returncode == 0, f"the marked client failed: {done.stderr}")
        hello, answer = json.loads(done.stdout)
        check("result" in hello, f"the marked client never spoke to the daemon: {hello}")
        log(f"a spawn-marked files.write: {json.dumps(answer)}")
        check(answer.get("error", {}).get("code") == FORBIDDEN, f"not refused: {answer}")
        check(not (project / "written-by-an-agent.txt").exists(), "a marked process saved a file")

    scenario("editor: type and save through the real relay", save)
    scenario("editor: a spawn-marked process saves nothing", spawn_marked)

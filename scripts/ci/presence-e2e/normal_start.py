"""Terminals in the app as a user starts it, run by panes.py after its WebDriver scenarios.

WebKit's driver sets WEBKIT_INSPECTOR_SERVER on the app it launches, and the app then refuses every
terminal, so WebDriver can show neither that a terminal works nor that a mod frame or a Preview page
is refused for its own sake. Here the release app starts without a driver, on the home panes.py
prepared: its window is read through the accessibility bus and gets real clicks and keys (xdotool).
"""

from __future__ import annotations

import json
import re
import subprocess
import time
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Callable, Dict, Iterator, List, Optional

import drive
from drive import Atspi, Failed, check, log, scenario
from gi.repository import GLib

INSPECTOR = "WEBKIT_INSPECTOR"
# What panes.py's ATTEMPTS report: a terminal and a save, each through the bridge and both addresses.
ATTEMPTED = {"bridge", "ipc", "http", "saveBridge", "saveIpc", "saveHttp"}


def nodes() -> Iterator[Any]:
    """Every accessible of the app, its page and the page's frames included."""
    desktop = Atspi.get_desktop(0)
    desktop.clear_cache()
    waiting = [
        app
        for app in (desktop.get_child_at_index(i) for i in range(desktop.get_child_count()))
        if app is not None and app.get_name() == "imperium-desktop"
    ]
    while waiting:
        node = waiting.pop()
        yield node
        children = (node.get_child_at_index(i) for i in range(node.get_child_count()))
        waiting += [child for child in children if child is not None]


def words(node: Any) -> str:
    """A node's name and text."""
    text = node.get_text_iface()
    shown = Atspi.Text.get_text(text, 0, Atspi.Text.get_character_count(text)) if text else ""
    return f"{node.get_name() or ''}\n{shown or ''}"


def wait_for(what: str, look: Callable[[], Any], limit: int = 60) -> Any:
    """Asks `look` until it gives something; the page may change while it is read."""
    deadline = time.time() + limit
    while time.time() < deadline:
        try:
            found = look()
        except GLib.Error:
            found = None
        if found:
            return found
        time.sleep(0.5)
    raise Failed(f"the app, started normally, never showed {what}")


def named(start: str, role: Optional[Any] = None) -> Any:
    """The visible node whose name starts with `start`."""

    def look() -> Any:
        """One pass over the window."""
        for node in nodes():
            if (node.get_name() or "").startswith(start) and role in (None, node.get_role()):
                if node.get_state_set().contains(Atspi.StateType.SHOWING):
                    return node
        return None

    return wait_for(repr(start), look)


def xdotool(*args: str) -> None:
    """Real input to the display."""
    done = subprocess.run(["xdotool", *args], capture_output=True, text=True, timeout=60)
    check(done.returncode == 0, f"xdotool {args[0]} failed: {done.stderr}")


def click(node: Any) -> None:
    """Gives the app's window the keyboard and clicks the middle of a node."""
    box = node.get_component_iface().get_extents(Atspi.CoordType.SCREEN)
    check(box.width > 0 and box.height > 0, f"{node.get_name()!r} has no place on the screen")
    # No window manager runs on this display, so nothing else gives the window the keyboard.
    xdotool("search", "--onlyvisible", "--limit", "1", "--name", "^Imperium$", "windowfocus")
    xdotool("mousemove", str(box.x + box.width // 2), str(box.y + box.height // 2), "click", "1")


def find_file() -> None:
    """Puts the keyboard in the Files panel's finder. The empty panel has a button of the same name,
    and both are disabled until the app is connected: only the field is taken, once it takes input,
    and clicked until it has the focus, so nothing is typed into the page."""
    roles = (Atspi.Role.COMBO_BOX, Atspi.Role.ENTRY)
    needed = (Atspi.StateType.SHOWING, Atspi.StateType.ENABLED, Atspi.StateType.SENSITIVE)

    def look() -> Any:
        """The field, once it has the keyboard."""
        for node in nodes():
            if node.get_name() == "Find a file" and node.get_role() in roles:
                states = node.get_state_set()
                if all(states.contains(state) for state in needed):
                    if states.contains(Atspi.StateType.FOCUSED):
                        return node
                    click(node)
        return None

    wait_for("the file finder with the keyboard", look)


def type_into(node: Any, text: str) -> None:
    """Clicks the middle of a node, then types `text` and Enter."""
    click(node)
    xdotool("type", "--delay", "40", text)
    xdotool("key", "Return")


def shells(daemon: int) -> int:
    """How many terminals the daemon runs: the ttys of the processes below it."""
    listed = subprocess.run(["ps", "-eo", "pid=,ppid=,tty="], capture_output=True, text=True, check=True)
    rows = [line.split() for line in listed.stdout.splitlines()]
    below, ttys = {str(daemon)}, set()
    while True:
        more = [row for row in rows if row[1] in below and row[0] not in below]
        if not more:
            return len(ttys)
        below |= {row[0] for row in more}
        ttys |= {row[2] for row in more if row[2] != "?"}


@contextmanager
def started(name: str) -> Iterator["subprocess.Popen[bytes]"]:
    """The release app, started without a driver on the prepared home; stopped on leaving."""
    environment = {key: value for key, value in drive.env().items() if not key.startswith(INSPECTOR)}
    with open(drive.LOGS / f"{name}.log", "w") as out:
        app = subprocess.Popen([str(drive.APP)], env=environment, stdout=out, stderr=subprocess.STDOUT)
    try:
        yield app
    finally:
        log(f"{name}: {'alive' if app.poll() is None else f'exited with {app.returncode}'}")
        drive.describe_screen(name)
        app.terminate()
        try:
            app.wait(timeout=30)
        except subprocess.TimeoutExpired:
            app.kill()


def run(daemon: int, page: str, results: List[Dict[str, str]], written: Path) -> None:
    """Starts the app without a driver and runs its scenarios. `results` gets what the page at
    `page` reports; no attempt may make the file `written`."""
    results.clear()

    def refused(who: str, result: Dict[str, str]) -> None:
        """Every attempt failed while terminals work in this same app, and none was opened."""
        log(f"{who} tried: {json.dumps(result)}")
        check(set(result) == ATTEMPTED, f"{who} did not make every attempt: {result}")
        check("accepted" not in result.values(), f"{who} got through: {result}")
        check(not written.exists(), f"{who} saved a file")
        check(INSPECTOR not in str(result), f"{who} was refused for the inspector: {result}")
        check(shells(daemon) == 1, f"{who} left a terminal: {shells(daemon)} run")

    def terminal() -> None:
        """Opens a terminal, types into it and reads the shell's answer on screen."""
        check(shells(daemon) == 0, "a terminal ran before one was opened")
        drive.press(named("New terminal", Atspi.Role.PUSH_BUTTON))
        # The shell works the sum out, so the typed line alone cannot pass for its answer.
        type_into(named("Terminal: "), "echo pane-$((40+2))-sentinel")
        wait_for("the shell's answer", lambda: any("pane-42-sentinel" in words(node) for node in nodes()))
        check(shells(daemon) == 1, f"one terminal expected: {shells(daemon)} run")

    def mod_frame() -> None:
        """The mod's sandboxed frame gets no terminal."""

        def told() -> Any:
            """What the mod wrote into its frame."""
            return next(filter(None, (re.search(r'\{"bridge".*\}', words(node)) for node in nodes())), None)

        refused("the mod frame", json.loads(wait_for("the mod's result", told)[0]))

    def preview_page() -> None:
        """A page in the Preview panel gets no terminal."""
        type_into(named("Preview address"), page)
        wait_for("the Preview page's result", lambda: results)
        refused("the Preview page", results[0])

    with started("app-normal-start"):
        scenario("normal start: a terminal through the real relay", terminal)
        scenario("normal start: a mod frame opens no terminal and saves no file", mod_frame)
        scenario("normal start: a Preview page opens no terminal and saves no file", preview_page)

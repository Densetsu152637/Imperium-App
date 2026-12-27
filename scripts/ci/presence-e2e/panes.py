"""The terminal and Files panes, end to end, run by run.sh after drive.py on the same display.

The release daemon and the release desktop app, on a scratch home of their own. Under WebDriver: the
Terminal panel says that terminals are off (WebKit's driver sets WEBKIT_INSPECTOR_SERVER, which the
app refuses), a file opens in the Files panel at a line, and a file a reply names is a link that
opens there. Then normal_start.py starts the app without a driver: a terminal opened through the
app's real relay takes keystrokes and shows what the shell answers, and a real mod frame and a real
Preview page each try to open one, through Tauri's bridge and by a direct request to its IPC
address, and get none. The browser checks (apps/desktop/e2e) replace the app's native side, so this
is where the whole chain runs. Uses drive.py's daemon, driver and helpers.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, List

import drive
import editor
import normal_start
from drive import Driver, Failed, check, log, scenario, webdriver, write

SCRATCH = Path(os.environ.get("RUNNER_TEMP", "/tmp"))
PROJECT = SCRATCH / "panes-e2e-project"
# A home and logs of its own: drive.py's helpers read these names when they are called.
drive.HOME = SCRATCH / "panes-e2e-home"
drive.LOGS = drive.LOGS / "panes"

ELEMENT = "element-6066-11e4-a52e-4f735466cecf"
ENTER = "\ue007"
# The file no frame or page may make.
WRITTEN = "written-by-a-page.txt"

# What a frame tries. `accepted` is the only bad answer: no bridge, a refusal and no answer at all
# are each a terminal that was not opened, which normal_start.py also checks in the daemon's shells.
ATTEMPTS = """
const args = { url: URL_JSON, sessionId: SESSION_JSON, cols: 80, rows: 24, onEvent: "__CHANNEL__:1" };
const save = SAVE_JSON;
const settled = (work) => Promise.race([
  Promise.resolve().then(work).then(() => "accepted", (error) => "refused: " + error),
  new Promise((resolve) => setTimeout(() => resolve("no answer"), 10000)),
]);
const request = (address, body) => async () => {
  const answer = await fetch(address, {
    method: "POST",
    headers: { "Content-Type": "application/json", "Tauri-Callback": "1", "Tauri-Error": "2", "Tauri-Invoke-Key": "" },
    body: JSON.stringify(body),
  });
  if (!answer.ok || answer.headers.get("Tauri-Response") === "error") throw new Error("status " + answer.status);
};
const bridged = async (command, body) =>
  window.__TAURI_INTERNALS__ ? await settled(() => window.__TAURI_INTERNALS__.invoke(command, body)) : "no bridge";
const attempts = async () => ({
  bridge: await bridged("terminal_open", args),
  ipc: await settled(request("ipc://localhost/terminal_open", args)),
  http: await settled(request("http://ipc.localhost/terminal_open", args)),
  saveBridge: await bridged("files_write", save),
  saveIpc: await settled(request("ipc://localhost/files_write", save)),
  saveHttp: await settled(request("http://ipc.localhost/files_write", save)),
});
"""


def save_args(session: str) -> Dict[str, Any]:
    """`files_write`'s arguments at their strongest: with the daemon's own token."""
    params = editor.new_file_params(session, WRITTEN)
    return {"daemon": editor.endpoint()["token"], "params": params}


def attempts(url: str, session: str) -> str:
    """The attempts' script for one daemon and session."""
    script = ATTEMPTS.replace("URL_JSON", json.dumps(url)).replace("SESSION_JSON", json.dumps(session))
    return script.replace("SAVE_JSON", json.dumps(save_args(session)))


# ---- The app's window ----


def ask(driver: Driver, command: str, args: Dict[str, Any]) -> Dict[str, Any]:
    """Calls one of the app's native commands from its main window: its `ok` or its `error`."""
    return webdriver(
        "POST",
        f"/session/{driver.session}/execute/async",
        {
            "script": "const [command, args, done] = arguments;"
            "window.__TAURI_INTERNALS__.invoke(command, args)"
            ".then(ok => done({ok}), error => done({error: String(error)}));",
            "args": [command, args],
        },
        timeout=120,
    )


def invoke(driver: Driver, command: str, args: Dict[str, Any]) -> Any:
    """Calls one of the app's native commands, which must succeed; the answer."""
    answer = ask(driver, command, args)
    check("ok" in answer, f"{command} failed: {answer}")
    return answer["ok"]


def user_call(driver: Driver, method: str, params: Dict[str, Any]) -> Any:
    """A daemon call made as the user, through the app's own connection."""
    token = json.loads((drive.HOME / "data/daemon.json").read_text())["token"]
    return invoke(driver, "runtime_user_call", {"method": method, "params": params, "daemon": token})


def type_keys(driver: Driver, text: str) -> None:
    """Real key presses, to whatever has the keyboard."""
    presses: List[Dict[str, str]] = []
    for key in text:
        presses += [{"type": "keyDown", "value": key}, {"type": "keyUp", "value": key}]
    webdriver(
        "POST",
        f"/session/{driver.session}/actions",
        {"actions": [{"type": "key", "id": "keyboard", "actions": presses}]},
    )


def focus(driver: Driver, selector: str) -> None:
    """Gives an element the keyboard."""
    driver.ui_wait(selector)
    check(
        driver.js(
            "const el = document.querySelector(arguments[0]); el.focus(); return document.activeElement === el;",
            selector,
        ),
        f"{selector} did not take the keyboard",
    )


def in_frame(driver: Driver, selector: str, script: str, limit: int = 60) -> str:
    """Runs `script` inside a frame of the window until it returns text; the text."""
    driver.ui_wait(selector)
    found = webdriver(
        "POST", f"/session/{driver.session}/element", {"using": "css selector", "value": selector}
    )
    webdriver("POST", f"/session/{driver.session}/frame", {"id": {ELEMENT: found[ELEMENT]}})
    try:
        deadline = time.time() + limit
        while time.time() < deadline:
            text = driver.js(script)
            if text:
                return text
            time.sleep(0.5)
        raise Failed(f"the frame {selector!r} reported nothing")
    finally:
        webdriver("POST", f"/session/{driver.session}/frame", {"id": None})


# ---- The Preview page ----


class Page(BaseHTTPRequestHandler):
    """A page a project might serve: it makes the attempts and posts what came of them back."""

    script = ""
    results: List[Dict[str, str]] = []

    def do_GET(self) -> None:
        """The page."""
        body = (
            "<!doctype html><title>preview</title><script>"
            + self.script
            + "attempts().then((result) => fetch('/result', { method: 'POST', body: JSON.stringify(result) }));"
            + "</script>"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        """The page's report."""
        body = self.rfile.read(int(self.headers["Content-Length"]))
        Page.results.append(json.loads(body))
        self.send_response(204)
        self.end_headers()

    def log_message(self, format: str, *args: Any) -> None:
        """Requests are not logged to the job's output."""


# ---- The model ----

# One file of the session, by its line, and one outside its folders.
REPLY = "See src/lib.rs:5 and /etc/passwd:1 for it."


class Model(BaseHTTPRequestHandler):
    """An OpenAI-compatible endpoint whose every answer is `REPLY`."""

    def do_POST(self) -> None:
        """The one reply, as a stream."""
        self.rfile.read(int(self.headers["Content-Length"]))
        chunks = [
            {"choices": [{"delta": {"content": REPLY}}]},
            {"choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 9}},
        ]
        body = "".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks) + "data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, format: str, *args: Any) -> None:
        """Requests are not logged to the job's output."""


def wait_for_reply(session: str) -> None:
    """Waits until the session's journal holds the reply."""
    journal = drive.HOME / "data/sessions" / f"{session}.jsonl"
    deadline = time.time() + 60
    while time.time() < deadline:
        if journal.exists() and REPLY in journal.read_text():
            return
        time.sleep(0.5)
    raise Failed("the session's reply never came: see daemon.log")


# ---- Setting up ----


def make_project() -> None:
    """The session's folder: a file whose twelfth line says so."""
    lines = [f"// line {number}" for number in range(1, 21)]
    lines[11] = "// the twelfth line"
    write(PROJECT / "src/lib.rs", "\n".join(lines) + "\n")


def make_mod(script: str) -> None:
    """A mod with one panel that makes the attempts and shows what came of them, installed by hand
    in the user's mods folder. It asks for no permission."""
    folder = drive.HOME / "config/mods/pane-probe"
    panels = [{"id": "probe", "title": "Pane probe", "slot": "sidebar.right"}]
    manifest = {
        "id": "pane-probe",
        "name": "Pane probe",
        "version": "0.1.0",
        "entry": "index.js",
        "permissions": [],
        "contributes": {"panels": panels},
    }
    write(folder / "mod.json", json.dumps(manifest))
    write(
        folder / "index.js",
        'import { defineMod } from "@imperium/mod-sdk";\n'
        + script
        + "export default defineMod({\n"
        + '  id: "pane-probe",\n  permissions: [],\n'
        + f"  contributes: {{ panels: {json.dumps(panels)} }},\n"
        + "  activate(ctx) {\n"
        + "    attempts().then((result) => {\n"
        + '      const shown = document.createElement("pre");\n'
        + '      shown.id = "result";\n'
        + "      shown.textContent = JSON.stringify(result);\n"
        + '      ctx.panel("probe").render(shown);\n'
        + "    });\n  },\n});\n",
    )


def make_layout(environment: str, session: str, main_panels: List[str]) -> None:
    """The window as a user who opened these panels left it: the tour done, the session selected.
    `main_panels` are the middle column's tabs, the first on screen."""
    desktop = drive.HOME / "config/desktop"
    tour = {"outcome": "skipped", "at": "2026-01-01T00:00:00.000Z"}
    settings = {
        "version": 1,
        "tour": tour,
        "restoreSession": True,
        "enabledMods": {"pane-probe": True},
    }
    write(desktop / "settings.json", json.dumps(settings))
    layout = {
        "arrangement": [
            {"id": "left", "panels": ["session"]},
            {"id": "main", "panels": main_panels},
            {"id": "right", "panels": ["preview", "mod:pane-probe:probe"]},
        ],
        # Every other panel would share the right column and leave Preview only its header.
        "hidden": "agents review models telemetry resources usage worktrees browser".split()
        + ([] if "terminal" in main_panels else ["terminal"]),
        "introduced": ["files", "terminal"],
        "environment": environment,
        "session": session,
    }
    write(desktop / "layout.json", json.dumps(layout))


def main() -> None:
    """Sets up a session, then runs the `panes` scenarios."""
    for folder in (drive.HOME, PROJECT):
        shutil.rmtree(folder, ignore_errors=True)
    drive.LOGS.mkdir(parents=True, exist_ok=True)
    make_project()
    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    daemon = drive.start_daemon(
        '[models]\ndefault = "fake:m"\n'
        f'[endpoints.fake]\nbase_url = "http://127.0.0.1:{model.server_address[1]}/v1"\n'
        "[workflow]\nenabled = false\n[memory]\nenabled = false\n"
    )
    driver = None
    server = None
    try:
        # A first run of the app makes the project and the session, as its user.
        driver = Driver("setup")
        environment = user_call(
            driver,
            "environments.create",
            {"name": "Panes", "folders": [str(PROJECT)], "project_worktrees": False},
        )["id"]
        session = user_call(driver, "session.create", {"environment_id": environment})["session_id"]
        user_call(driver, "session.send", {"session_id": session, "text": "Where is it?"})
        wait_for_reply(session)
        url = invoke(driver, "daemon_endpoint", {"autostart": False})["url"]
        driver.close()
        driver = None

        script = attempts(url, session)
        make_mod(script)
        make_layout(environment, session, ["terminal", "files"])
        Page.script = script
        server = ThreadingHTTPServer(("127.0.0.1", 0), Page)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        page = f"http://127.0.0.1:{server.server_address[1]}/"

        driver = Driver("panes")

        def terminals_off() -> None:
            """Under WebDriver the app refuses terminals: the panel and the relay both say why."""
            driver.ui_wait('[data-panel="terminal"]', "WEBKIT_INSPECTOR_SERVER is set", limit=60)
            told = ask(driver, "terminal_list", {"url": url, "sessionId": session})
            check("WEBKIT_INSPECTOR_SERVER is set" in told.get("error", ""), f"not refused: {told}")

        def saving_off() -> None:
            """Under WebDriver the save relay refuses and says why; nothing is written."""
            told = webdriver(
                "POST",
                f"/session/{driver.session}/execute/async",
                {
                    "script": "const [args, done] = arguments;"
                    "window.__TAURI_INTERNALS__.invoke('files_write', args)"
                    ".then(() => done('saved'), error => done(JSON.stringify(error)));",
                    "args": [save_args(session)],
                },
                timeout=120,
            )
            check("WEBKIT_INSPECTOR_SERVER is set" in told, f"not refused: {told}")
            check(not (PROJECT / WRITTEN).exists(), "the refused save wrote a file")

        def file_at_line() -> None:
            """Finds a file by name and line in the Files panel; it opens there."""
            focus(driver, '[data-panel="files"] input[aria-label="Find a file"]')
            type_keys(driver, "lib.rs:12")
            driver.ui_wait('[role=listbox][aria-label="Matching files"] [role=option]', "lib.rs")
            type_keys(driver, ENTER)
            driver.ui_wait('[data-panel="files"] .files-target-line', "the twelfth line")

        def transcript_links() -> None:
            """The tree lists the folder, a file a reply names opens at its line, and one outside
            the session's folders is not a link: `files.list`, `files.locate` and `files.stat`
            through the app's own connection."""
            driver.ui_wait('[data-panel="files"] [role=treeitem]', "src")
            driver.ui_wait('[data-panel="session"] .md-link-blocked', "/etc/passwd:1")
            driver.ui_click('[data-panel="session"] button.file-link', "src/lib.rs:5")
            driver.ui_wait('[data-panel="files"] .files-target-line', "// line 5")

        def refused(who: str, result: Dict[str, str]) -> None:
            """No attempt was accepted. No proof of the frame's own limits: every terminal is refused
            here (normal_start.py has that check)."""
            log(f"{who} tried: {json.dumps(result)}")
            check(set(result) == normal_start.ATTEMPTED, f"{who} did not make every attempt: {result}")
            check("accepted" not in result.values(), f"{who} got through: {result}")
            check(not (PROJECT / WRITTEN).exists(), f"{who} saved a file")

        def mod_frame() -> None:
            """The mod's sandboxed frame gets no terminal."""
            told = in_frame(
                driver,
                '[data-panel="mod:pane-probe:probe"] iframe.mod-frame',
                "return document.getElementById('result')?.textContent ?? null;",
            )
            refused("the mod frame", json.loads(told))

        def preview_page() -> None:
            """A page in the Preview panel gets no terminal."""
            focus(driver, 'input[aria-label="Preview address"]')
            type_keys(driver, page + ENTER)
            driver.ui_wait("iframe.preview-frame")
            deadline = time.time() + 60
            while not Page.results and time.time() < deadline:
                time.sleep(0.5)
            check(bool(Page.results), "the Preview page reported nothing")
            refused("the Preview page", Page.results[0])

        scenario("panes: WebDriver turns terminals off", terminals_off)
        scenario("editor: WebDriver turns saving off", saving_off)
        scenario("panes: a file at a line in the Files panel", file_at_line)
        scenario("panes: a file a reply names", transcript_links)
        scenario("panes: a mod frame makes its attempts (no proof: all terminals are off)", mod_frame)
        scenario("panes: a Preview page makes its attempts (no proof: all terminals are off)", preview_page)
        driver.close()
        driver = None
        normal_start.run(daemon.pid, page, Page.results, PROJECT / WRITTEN)
        # The editor alone in the middle, so the Files panel is the tab on screen.
        make_layout(environment, session, ["files"])
        editor.run(PROJECT, session)
        log("all pane scenarios passed")
    finally:
        if shutil.which("import"):
            subprocess.run(["import", "-window", "root", str(drive.LOGS / "screen.png")], check=False)
        if driver:
            driver.close()
        if server:
            server.shutdown()
        model.shutdown()
        daemon.terminate()
        try:
            daemon.wait(timeout=30)
        except subprocess.TimeoutExpired:
            daemon.kill()


if __name__ == "__main__":
    try:
        main()
    except Failed as failure:
        log(f"FAILED: {failure}")
        sys.exit(1)

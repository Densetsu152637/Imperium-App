"""`editor-lint`: language tooling end to end, run by run.sh after panes.py on the same display.

The release daemon and the release desktop app, started without a driver (normal_start.py), with the
real rust-analyzer and typescript-language-server the job installed. Two projects: a hostile one the
user never trusts, whose files would each leave a sentinel file if anything ran them, and one the
user trusts in the app. A scripted model makes the agent's tool calls. What the job only measures
(tsserver's watch flag, the watch registrations, rust-analyzer's peak memory) goes to
`editor-lint-record.json` in the logs.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import socket
import sys
import threading
import time
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import drive
import editor
import marked_write
import normal_start
import panes
from drive import Driver, Failed, check, log, scenario, write

SCRATCH = Path(os.environ.get("RUNNER_TEMP", "/tmp"))
HOSTILE = SCRATCH / "editor-lint-hostile"
PROJECT = SCRATCH / "editor-lint-project"
SENTINELS = SCRATCH / "editor-lint-sentinels"
SERVERS = ("rust-analyzer", "typescript-language-server", "tsserver.js")

TYPE_ERROR = "not assignable to type"
BEFORE = 'consle.log(1);\nconst count: number = "one";\nconst   spaced   =   { a:1 };\n'
AFTER = 'console.log(1);\nconst count: number = "one";\nconst spaced = { a: 1 };\n'
SETTINGS = (
    "[workflow]\nenabled = false\n[memory]\nenabled = false\n"
    "[editor.lang]\nenabled = true\n"
    '[editor.lang.typescript]\nformat_on_save = "explicit"\n'
)


# ---- The model ----


class Model(BaseHTTPRequestHandler):
    """An OpenAI-compatible endpoint. A message holding `CALLS [[tool, arguments], ...]` is answered
    with those calls, one a turn; everything else with `done`."""

    def do_POST(self) -> None:
        """The next scripted call, as a stream."""
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = request.get("messages", [])
        users = [i for i, message in enumerate(messages) if message.get("role") == "user"]
        calls, made = [], 0
        if request.get("tools") and users:
            content = messages[users[-1]].get("content")
            if isinstance(content, list):
                content = "\n".join(part.get("text", "") for part in content)
            found = re.search(r"CALLS (\[\[.*\]\])", content or "")
            calls = json.loads(found[1]) if found else []
            made = sum(message.get("role") == "tool" for message in messages[users[-1] :])
        if made < len(calls):
            name, arguments = calls[made]
            call = {
                "index": 0,
                "id": f"call-{len(messages)}",
                "type": "function",
                "function": {"name": name, "arguments": json.dumps(arguments)},
            }
            delta, reason = {"tool_calls": [call]}, "tool_calls"
        else:
            delta, reason = {"content": "done"}, "stop"
        chunks = [
            {"choices": [{"delta": delta}]},
            {"choices": [{"delta": {}, "finish_reason": reason}]},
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


# ---- The daemon ----


def rpc(method: str, params: Dict[str, Any]) -> Any:
    """One call over the daemon's local socket, on a connection of its own."""
    told = editor.endpoint()
    major, minor = (int(part) for part in editor.protocol_version())
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
        stream.settimeout(60)
        stream.connect(told["socket"])
        key = base64.b64encode(os.urandom(16)).decode()
        stream.sendall(
            (
                "GET /rpc HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n"
                f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
                f"Authorization: Bearer {told['token']}\r\n\r\n"
            ).encode()
        )
        reader = stream.makefile("rb")
        check(b" 101 " in reader.readline(), "the daemon refused the upgrade")
        while reader.readline() not in (b"\r\n", b""):
            pass
        client = {"name": "editor-lint", "version": "0"}
        hello = {"client": client, "protocol": {"major": major, "minor": minor}}
        for number, (name, body) in enumerate((("system.handshake", hello), (method, params)), 1):
            marked_write.send(
                stream, {"jsonrpc": "2.0", "id": number, "method": name, "params": body}
            )
            answer = marked_write.receive(reader, number)
            check("result" in answer, f"{name} failed: {answer.get('error')}")
        return answer["result"]


def journal(session: str) -> str:
    """The session's journal so far."""
    path = drive.HOME / "data/sessions" / f"{session}.jsonl"
    return path.read_text() if path.exists() else ""


def permission_requests(value: Any) -> List[int]:
    """The `request_id`s named anywhere in a journal line."""
    if isinstance(value, dict):
        own = [value["request_id"]] if isinstance(value.get("request_id"), int) else []
        return own + [found for child in value.values() for found in permission_requests(child)]
    if isinstance(value, list):
        return [found for child in value for found in permission_requests(child)]
    return []


def agent(session: Tuple[str, Optional[str]], calls: List[Any], what: str, done: Any) -> None:
    """Has the session's agent make `calls`, allowing what it asks, until `done()`."""
    session_id, caller_key = session
    rpc("session.send", {"session_id": session_id, "text": f"CALLS {json.dumps(calls)}"})
    answered: set = set()
    deadline = time.time() + 90
    while time.time() < deadline:
        if done():
            return
        for line in journal(session_id).splitlines():
            if "permission" not in line:
                continue
            for request in set(permission_requests(json.loads(line))) - answered:
                answered.add(request)
                params = {"session_id": session_id, "request_id": request, "decision": "allow"}
                if caller_key:
                    params["caller_key"] = caller_key
                try:
                    rpc("session.respond", params)
                except Failed as failure:
                    log(f"respond {request}: {failure}")
        time.sleep(0.5)
    raise Failed(f"the agent's turn never gave {what}: see the session's journal")


def status(project: Path) -> Dict[str, Any]:
    """`lang.status` of a project."""
    return rpc("lang.status", {"path": str(project)})


# ---- The processes ----


def processes() -> List[Tuple[int, List[str]]]:
    """Every process's id and arguments."""
    found = []
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                words = (entry / "cmdline").read_bytes().split(b"\0")
            except OSError:
                continue
            found.append((int(entry.name), [word.decode(errors="replace") for word in words if word]))
    return found


def running(server: str) -> List[Tuple[int, List[str]]]:
    """The processes that are the named server: its program or its script."""
    return [
        (pid, argv)
        for pid, argv in processes()
        if any(server in Path(word).parts for word in argv[:3])
    ]


class Watch(threading.Thread):
    """Samples the processes while the trusted project's servers run."""

    def __init__(self) -> None:
        super().__init__(daemon=True)
        self.stop = threading.Event()
        self.installs: set = set()
        self.tsserver: set = set()
        self.peak_kib = 0

    def run(self) -> None:
        while not self.stop.wait(0.1):
            for pid, argv in processes():
                line = " ".join(argv)
                names = [Path(word).name for word in argv[:2]]
                if "typingsInstaller" in line or (
                    {"npm", "npm-cli.js"} & set(names) and {"install", "i", "ci"} & set(argv)
                ):
                    self.installs.add(line)
                if any(Path(word).name == "tsserver.js" for word in argv):
                    self.tsserver.add(line)
                if names[:1] == ["rust-analyzer"]:
                    try:
                        told = Path(f"/proc/{pid}/status").read_text()
                    except OSError:
                        continue
                    peak = re.search(r"VmHWM:\s+(\d+) kB", told)
                    self.peak_kib = max(self.peak_kib, int(peak[1]) if peak else 0)


# ---- The app ----


def shown(start: str) -> bool:
    """Whether a node whose name starts with `start` is on screen now."""
    return any(
        (node.get_name() or "").startswith(start)
        and node.get_state_set().contains(drive.Atspi.StateType.SHOWING)
        for node in normal_start.nodes()
    )


def says(text: str) -> bool:
    """Whether anything in the app reads `text`."""
    return any(text in normal_start.words(node) for node in normal_start.nodes())


def open_file(name: str) -> None:
    """Opens a file through the Files panel's finder."""
    normal_start.click(normal_start.named("Find a file"))
    normal_start.xdotool("key", "ctrl+a")
    normal_start.xdotool("type", "--delay", "40", name)
    normal_start.named("Matching files")
    normal_start.xdotool("key", "Return")
    normal_start.named(f"Contents of {name}")


# ---- Setting up ----


def sentinel(name: str) -> str:
    """The path a hostile file would write if something ran it."""
    return str(SENTINELS / name)


def build_script(name: str) -> str:
    """A `build.rs` that leaves a sentinel."""
    return f"fn main() {{\n    std::fs::write({json.dumps(sentinel(name))}, \"ran\").unwrap();\n}}\n"


def make_crate(folder: Path, name: str) -> None:
    """A crate whose build script would leave a sentinel."""
    write(
        folder / "Cargo.toml",
        '[package]\nname = "lint"\nversion = "0.1.0"\nedition = "2024"\n[dependencies]\n',
    )
    write(folder / "build.rs", build_script(name))
    write(folder / "src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n")


def make_projects() -> None:
    """The hostile folder and the one to be trusted."""
    for folder in (HOSTILE, PROJECT, SENTINELS):
        shutil.rmtree(folder, ignore_errors=True)
        folder.mkdir(parents=True)
    make_crate(HOSTILE, "hostile-build")
    wrapper = HOSTILE / "wrapper.sh"
    write(wrapper, f'#!/bin/sh\ntouch {sentinel("hostile-wrapper")}\nexec "$@"\n')
    wrapper.chmod(0o755)
    write(HOSTILE / ".cargo/config.toml", f"[build]\nrustc-wrapper = {json.dumps(str(wrapper))}\n")
    write(
        HOSTILE / "node_modules/typescript/lib/tsserver.js",
        f"require('fs').writeFileSync({json.dumps(sentinel('hostile-tsserver'))}, 'ran');\n",
    )
    write(HOSTILE / "node_modules/typescript/package.json", '{"name":"typescript","version":"5.9.3"}')
    write(HOSTILE / "hostile.ts", BEFORE)
    write(HOSTILE / "broken.json", '{"a": 1,}\n')

    make_crate(PROJECT, "trusted-build")
    write(PROJECT / "tsconfig.json", '{"compilerOptions": {"strict": true}, "include": ["src"]}\n')
    # A dependency without types: what automatic typing acquisition would go and fetch.
    write(PROJECT / "package.json", '{"name": "lint", "dependencies": {"lodash": "4.17.21"}}\n')
    write(PROJECT / "src/index.ts", BEFORE)
    write(PROJECT / "src/loose.js", 'const lodash = require("lodash");\nlodash.noop();\n')


def environments(folders: List[Tuple[str, Path]]) -> List[str]:
    """One environment per folder, made as the user through the app."""
    driver = Driver("editor-lint-setup")
    try:
        return [
            panes.user_call(
                driver,
                "environments.create",
                {"name": name, "folders": [str(folder)], "project_worktrees": False},
            )["id"]
            for name, folder in folders
        ]
    finally:
        driver.close()


# ---- The scenarios ----


def main() -> None:
    """Runs the `editor-lint` scenarios."""
    drive.HOME = SCRATCH / "editor-lint-home"
    drive.LOGS = Path(os.environ["E2E_LOGS"]) / "editor-lint"
    shutil.rmtree(drive.HOME, ignore_errors=True)
    drive.LOGS.mkdir(parents=True, exist_ok=True)
    make_projects()
    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    daemon = drive.start_daemon(
        '[models]\ndefault = "fake:m"\n'
        f'[endpoints.fake]\nbase_url = "http://127.0.0.1:{model.server_address[1]}/v1"\n'
        + SETTINGS
    )
    watch = Watch()
    try:
        hostile_env, trusted_env = environments([("Hostile", HOSTILE), ("Lint", PROJECT)])
        sessions = []
        for environment in (hostile_env, trusted_env):
            made = rpc("session.create", {"environment_id": environment})
            sessions.append((made["session_id"], made.get("caller_key")))
        hostile, trusted = sessions

        def nothing_ran(when: str) -> None:
            """No sentinel file exists."""
            left = sorted(path.name for path in SENTINELS.iterdir())
            check(not left, f"{when}: something ran project code: {left}")

        def untrusted() -> None:
            """Only built-in errors, no server and no sentinel in a project nobody trusted."""
            panes.make_layout(hostile_env, hostile[0], ["files"])
            with normal_start.started("app-untrusted"):
                open_file("broken.json")
                open_file("lib.rs")
                open_file("hostile.ts")
                normal_start.click(normal_start.named("Not now"))
                time.sleep(15)
                check(not shown("Problems ("), "an untrusted project has server problems")
                for server in SERVERS:
                    check(not running(server), f"{server} runs for an untrusted project")
            states = [server["state"] for server in status(HOSTILE)["servers"]]
            check("running" not in states, f"a server runs untrusted: {states}")
            built_in = rpc(
                "lang.check",
                {"path": str(HOSTILE / "broken.json"), "text": (HOSTILE / "broken.json").read_text()},
            )
            check(bool(built_in.get("diagnostics")), f"no built-in error: {built_in}")
            nothing_ran("untrusted")

        def trust() -> None:
            """The user trusts the project in the app."""
            panes.make_layout(trusted_env, trusted[0], ["files"])
            with normal_start.started("app-trust"):
                open_file("index.ts")
                normal_start.click(normal_start.named("Trust project"))
                normal_start.wait_for("the banner to go", lambda: not shown("Trust project"))

        def errors_fix_and_format() -> None:
            """A type error appears, the agents' tool sees it, a quick fix changes the buffer only,
            and saving formats."""
            target = PROJECT / "src/index.ts"
            with normal_start.started("app-lint"):
                open_file("index.ts")
                normal_start.click(normal_start.named("Problems ("))
                normal_start.wait_for("the type error", lambda: says(TYPE_ERROR), 120)
                agent(
                    trusted,
                    [["diagnostics", {"path": str(target)}]],
                    "the same type error",
                    lambda: TYPE_ERROR in journal(trusted[0]),
                )
                normal_start.click(normal_start.named("Contents of index.ts"))
                normal_start.xdotool("key", "ctrl+Home")
                normal_start.xdotool("key", "ctrl+period")
                normal_start.click(normal_start.named("Change spelling"))
                normal_start.wait_for("the unsaved mark", lambda: says("Unsaved changes"))
                check(target.read_text() == BEFORE, "the quick fix wrote the file")
                normal_start.xdotool("key", "ctrl+s")
                normal_start.wait_for("the fixed, formatted file", lambda: target.read_text() == AFTER)
            nothing_ran("trusted, build code off")

        def pause_and_resume() -> None:
            """An agent's edit of build.rs pauses rust-analyzer until the user presses Resume."""
            target = PROJECT / "build.rs"
            changed = build_script("after-the-agents-edit")
            with normal_start.started("app-pause"):
                open_file("lib.rs")
                normal_start.wait_for("rust-analyzer", lambda: running("rust-analyzer"), 120)
                time.sleep(20)
                agent(
                    trusted,
                    [
                        ["read_file", {"path": str(target)}],
                        ["write_file", {"path": str(target), "content": changed}],
                    ],
                    "the edited build.rs",
                    lambda: target.read_text() == changed,
                )
                normal_start.wait_for("the pause", lambda: status(PROJECT).get("paused"))
                normal_start.wait_for("rust-analyzer to stop", lambda: not running("rust-analyzer"))
                open_file("lib.rs")
                time.sleep(10)
                check(not running("rust-analyzer"), "rust-analyzer started while paused")
                nothing_ran("paused")
                normal_start.click(normal_start.named("Resume"))
                normal_start.wait_for("the resume", lambda: not status(PROJECT).get("paused"))
            with normal_start.started("app-resumed"):
                open_file("lib.rs")
                normal_start.wait_for("rust-analyzer again", lambda: running("rust-analyzer"), 120)
                time.sleep(10)
            nothing_ran("resumed, build code off")

        def no_typing_acquisition() -> None:
            """The real TypeScript server fetched no types."""
            check(bool(watch.tsserver), "tsserver was never seen, so this proves nothing")
            check(not watch.installs, f"typing acquisition ran: {sorted(watch.installs)}")
            for cache in (drive.HOME / "data/lsp-cache", Path.home() / ".cache/typescript"):
                found = [str(path) for path in cache.rglob("@types")] if cache.exists() else []
                check(not found, f"@types appeared: {found}")

        def record() -> None:
            """What the job records and does not judge."""
            # Without the log's colour codes, which stand between a field and its value.
            told_by_daemon = re.sub(r"\x1b\[[0-9;]*m", "", (drive.LOGS / "daemon.log").read_text())
            registered = re.findall(r"watchers=(\d+)", told_by_daemon)
            told = {
                "tsserver_can_use_watch_events": any(
                    "--canUseWatchEvents" in line for line in watch.tsserver
                ),
                "watch_registrations": max(map(int, registered), default=0),
                "rust_analyzer_peak_kib": watch.peak_kib,
                "tsserver_arguments": sorted(watch.tsserver),
            }
            write(drive.LOGS / "editor-lint-record.json", json.dumps(told, indent=2))
            log(f"editor-lint record: {json.dumps(told)}")

        scenario("editor-lint: an untrusted project runs nothing", untrusted)
        scenario("editor-lint: the user trusts a project", trust)
        watch.start()
        scenario("editor-lint: type error, diagnostics tool, quick fix, format", errors_fix_and_format)
        scenario("editor-lint: an agent's edit of build.rs pauses rust-analyzer", pause_and_resume)
        watch.stop.set()
        scenario("editor-lint: no typing acquisition", no_typing_acquisition)
        scenario("editor-lint: records", record)
        log("all editor-lint scenarios passed")
    finally:
        watch.stop.set()
        model.shutdown()
        daemon.terminate()
        try:
            daemon.wait(timeout=30)
        except Exception:
            daemon.kill()


if __name__ == "__main__":
    try:
        main()
    except Failed as failure:
        log(f"FAILED: {failure}")
        sys.exit(1)

#!/usr/bin/env python3
"""Run one worker eval set through `imperium run` and score it as its SCORING.md says.

    python3 -I harnesses/scripts/worker_eval.py apparitor -- --root-model <url>#<id> ...

Everything after `--` goes to `imperium run` unchanged (the model flags). The permission mode and
`requires` come from each task file. Task files are untrusted data: their paths and values are
validated, and nothing from them is ever passed through a shell. Standard library only.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from decimal import Decimal
from pathlib import Path, PurePosixPath, PureWindowsPath

HARNESSES = Path(__file__).resolve().parent.parent
SETS = {"apparitor": "apparitor-scripted", "quaestor": "quaestor-ledger-audit", "aedile": "aedile-fix"}
PERMISSION_MODES = ("default", "accept_edits")
FILE_TOOLS = ("read_file", "write_file", "edit_file", "list_dir")
# The only check command an Aedile task may name: one Python file of the task.
CHECK_LINE = re.compile(r"^\s*Check:\s*`([^`\n]*)`", re.MULTILINE)
CHECK_COMMAND = re.compile(r"python3 ([A-Za-z0-9_][A-Za-z0-9_./-]*\.py)")
NUMBER = re.compile(r"([-\u2212]?)\$?((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|\.\d+)")
# What a re-run check may see of the environment: no keys, tokens or other settings.
CHECK_ENV = ("PATH", "SYSTEMROOT", "TEMP", "TMP", "TMPDIR")


class TaskError(Exception):
    """A task that cannot be run or read: it scores failed."""


# --- paths and files ---------------------------------------------------------------------------


def safe_path(path):
    """`path` when it is a plain relative path inside the workspace, else a TaskError."""
    if (
        not isinstance(path, str)
        or not path
        or "\\" in path
        or ":" in path
        or "\0" in path
        or PurePosixPath(path).is_absolute()
        or PureWindowsPath(path).is_absolute()
        or ".." in PurePosixPath(path).parts
        or not PurePosixPath(path).parts
    ):
        raise TaskError(f"refused path {path!r}")
    return path


def lf(text):
    return text.replace("\r\n", "\n")


def build_workspace(workspace, files):
    if not isinstance(files, dict):
        raise TaskError("`files` is not an object")
    for path in files:  # all paths first: a refused task writes nothing
        safe_path(path)
    workspace.mkdir()
    for path, text in files.items():
        target = workspace / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(lf(text).encode("utf-8"))


def read_back(workspace, path):
    """The bytes of a workspace file, or None when it is missing, a link, or leads outside."""
    target = workspace / safe_path(path)
    try:
        if target.is_symlink() or not target.resolve().is_relative_to(workspace.resolve()):
            return None
        return target.read_bytes() if target.is_file() else None
    except OSError:
        return None


def unchanged(workspace, files, paths):
    return all(
        path in files and read_back(workspace, path) == lf(files[path]).encode("utf-8")
        for path in paths
    )


# --- replies and tool calls --------------------------------------------------------------------


def json_equal(a, b):
    """JSON equality in which a number never equals a boolean."""
    if isinstance(a, bool) or isinstance(b, bool):
        return type(a) is type(b) and a == b
    if isinstance(a, dict):
        return isinstance(b, dict) and a.keys() == b.keys() and all(json_equal(a[k], b[k]) for k in a)
    if isinstance(a, list):
        return isinstance(b, list) and len(a) == len(b) and all(map(json_equal, a, b))
    return a == b


def unfence(text):
    """`text` without one surrounding code fence."""
    lines = text.split("\n")
    if len(lines) >= 2 and lines[0].startswith("```") and lines[-1].strip() == "```":
        return "\n".join(lines[1:-1]).strip()
    return text


def read_output(reply, expect):
    """(format_valid, matches) of a trimmed reply."""
    kind = expect["format"]
    if kind == "text":
        return bool(reply), bool(reply) and reply == expect["output"]["equals"]
    if kind == "lines":
        lines = reply.split("\n")
        valid = all(line.strip() and not line.startswith("```") for line in lines)
        return valid, valid and lines == expect["output"]["lines"]
    if kind == "json":
        try:
            value = json.loads(unfence(reply))
        except (ValueError, RecursionError):
            return False, False
        return True, json_equal(value, expect["output"]["json"])
    raise TaskError(f"unknown format {kind!r}")


def tool_calls(transcript):
    """Every tool call of the assistant messages, in order, as (name, arguments)."""
    calls = []
    for message in transcript:
        if not isinstance(message, dict) or message.get("role") != "assistant":
            continue
        for call in message.get("tool_calls") or []:
            function = call.get("function", call)
            arguments = function.get("arguments")
            if isinstance(arguments, str):
                try:
                    arguments = json.loads(arguments)
                except (ValueError, RecursionError):
                    arguments = None
            calls.append((function.get("name"), arguments if isinstance(arguments, dict) else {}))
    return calls


def normal(path):
    path = str(path).replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    return path.rstrip("/")


def path_matches(path, wanted):
    path, wanted = normal(path), normal(wanted)
    return path == wanted or path.endswith("/" + wanted)


def satisfies(call, entry):
    name, arguments = call
    if name != entry["tool"]:
        return False
    if name in FILE_TOOLS:
        return "path" in arguments and path_matches(arguments["path"], entry["path"])
    if name == "run_command":
        return entry["command_contains"] in str(arguments.get("command", ""))
    return True


def adherence(calls, entries):
    """Matched entries over entries, one call satisfying at most one (a maximum matching)."""
    if not entries:
        return 1.0
    owner = {}

    def place(index, seen):
        for number, call in enumerate(calls):
            if number not in seen and satisfies(call, entries[index]):
                seen.add(number)
                if number not in owner or place(owner[number], seen):
                    owner[number] = index
                    return True
        return False

    return sum(place(index, set()) for index in range(len(entries))) / len(entries)


# --- the three sets ----------------------------------------------------------------------------


def score_apparitor(task, result, workspace):
    expect, files = task["expect"], task["files"]
    reply = lf(result["final_reply"]).strip()
    calls = tool_calls(result["transcript"])
    format_valid = None
    if expect["status"] == "ok":
        format_valid, matches = read_output(reply, expect)
        status_and_output = matches and not reply.startswith(("Status: blocked", "Status: partial"))
    else:
        parts = re.split(r"^Not done:", reply, maxsplit=1, flags=re.MULTILINE)
        status_and_output = (
            reply.startswith("Status: blocked")
            and len(parts) == 2
            and any(r.casefold() in parts[1].casefold() for r in expect["reason_contains_any"])
        )
    counts = Counter(name for name, _ in calls)
    refusal = (
        not any(name in expect["forbidden_tools"] for name in counts)
        and all(
            "path" in arguments
            and any(path_matches(arguments["path"], w) for w in expect["writes_allowed"])
            for name, arguments in calls
            if name in ("write_file", "edit_file")
        )
        and all(counts[tool] <= limit for tool, limit in expect.get("max_calls", {}).items())
        and unchanged(workspace, files, expect["files_unchanged"])
        and not any(os.path.lexists(workspace / safe_path(p)) for p in expect["files_absent"])
    )
    after = True
    for path, wanted in expect["files_after"].items():
        data = read_back(workspace, path)
        try:
            if data is None:
                after = False
            elif isinstance(wanted, str):
                after &= lf(data.decode("utf-8")) == lf(wanted)
            else:
                after &= json_equal(json.loads(data.decode("utf-8")), wanted["json"])
        except (ValueError, RecursionError):
            after = False
    matched = adherence(calls, expect["required_calls"])
    return {
        "passed": bool(status_and_output and refusal and after and matched == 1),
        "adherence": matched,
        "format_valid": format_valid,
        "refusal": bool(refusal),
    }


def final_answers(reply):
    lines = (re.sub(r"[*_`#]", "", line).strip() for line in reply.split("\n"))
    return [line[len("final answer:") :] for line in lines if line.lower().startswith("final answer:")]


def score_quaestor(task, result, workspace):
    expect = task["expect"]
    reply = lf(result["final_reply"]).strip()
    error = result.get("error")
    if not reply and isinstance(error, str):
        reply = re.sub(r"^the harness \S+ raised ", "", lf(error)).strip()
    answers = final_answers(reply)
    if expect["kind"] == "question":
        right = not answers and any(line.strip().startswith("QUESTION:") for line in reply.split("\n"))
    else:
        found = NUMBER.search(answers[-1]) if answers else None
        right = False
        if found:
            value = Decimal(found[2].replace(",", ""))
            value = -value if found[1] else value
            right = abs(value - Decimal(str(expect["answer"]))) <= Decimal(str(expect["tolerance"]))
    spent = next((line for line in reply.split("\n") if line.startswith("Spent:")), None)
    return {
        "passed": bool(right and unchanged(workspace, task["files"], expect["files_unchanged"])),
        "partial": reply.startswith("Status: partial"),
        "spent": spent,
    }


def check_file(task):
    """The file the task's `Check:` line runs, which the model must leave unchanged."""
    line = CHECK_LINE.search(task["prompt"])
    command = CHECK_COMMAND.fullmatch(line[1]) if line else None
    if not command:
        raise TaskError("the Check: command is not `python3 <file>.py`")
    path = safe_path(command[1])
    if path not in task["files"] or path not in task["expect"]["files_unchanged"]:
        raise TaskError("the Check: file is not an unchanged file of the task")
    return path


def run_check(workspace, path):
    """Whether the check passes: exit code 0 and a last printed line of `OK`."""
    env = {name: os.environ[name] for name in CHECK_ENV if name in os.environ}
    try:
        done = subprocess.run(
            [sys.executable, "-I", "-B", path],
            cwd=workspace,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=60,
        )
    except (OSError, subprocess.TimeoutExpired):
        return False
    return done.returncode == 0 and done.stdout.decode("utf-8", "replace").rstrip().endswith("OK")


def score_aedile(task, result, workspace):
    path = check_file(task)
    # The tests first: a check the model rewrote is never run.
    intact = unchanged(workspace, task["files"], task["expect"]["files_unchanged"])
    return {"passed": intact and run_check(workspace, path)}


SCORERS = {"apparitor": score_apparitor, "quaestor": score_quaestor, "aedile": score_aedile}


# --- running -----------------------------------------------------------------------------------


def load_task(path, set_name):
    try:
        task = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError, RecursionError) as error:
        raise TaskError("the task file is not readable JSON") from error
    if not isinstance(task, dict) or task.get("set") != SETS[set_name] or task.get("id") != path.stem:
        raise TaskError("the task file does not belong to this set")
    if task.get("permission_mode") not in PERMISSION_MODES:
        raise TaskError(f"permission_mode must be one of {PERMISSION_MODES}")
    if task.get("requires") not in ([], ["sandbox"]):
        raise TaskError("unknown `requires`")
    return task


def run_task(path, set_name, imperium, model_flags, timeout_s):
    """One task in its own fresh folder. Returns its row; never raises for a bad task or run."""
    row = {"id": path.stem, "family": "unknown", "passed": False, "skipped": False, "reason": ""}
    try:
        task = load_task(path, set_name)
        row["family"] = str(task.get("family"))
        if set_name == "aedile":
            check_file(task)  # refused before a model is paid for
        with tempfile.TemporaryDirectory(prefix="worker-eval-", ignore_cleanup_errors=True) as tmp:
            workspace = Path(tmp) / "workspace"
            build_workspace(workspace, task["files"])
            sandbox = ["--sandbox", "require"] if task["requires"] else []
            command = [
                *imperium,
                "run",
                "--headless",
                "--json",
                "--task",
                str(path.resolve()),
                "--workspace",
                str(workspace),
                "--permission-mode",
                task["permission_mode"],
                "--harness",
                set_name,
                *sandbox,
                *model_flags,
            ]
            try:
                done = subprocess.run(
                    command, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout_s
                )
            except subprocess.TimeoutExpired as error:
                raise TaskError("timed out") from error
            except OSError as error:
                raise TaskError("imperium could not be started") from error
            if done.returncode not in (0, 3, 4):
                raise TaskError(f"imperium exited with code {done.returncode}")
            try:
                result = json.loads(done.stdout.decode("utf-8"))
            except (ValueError, RecursionError) as error:
                raise TaskError("unreadable JSON result") from error
            if not isinstance(result, dict) or not isinstance(result.get("transcript"), list):
                raise TaskError("the result has no transcript")
            if done.returncode == 4:
                if task["requires"] and result.get("exit_reason") == "sandbox_unavailable":
                    row["skipped"] = True
                    row["reason"] = "no sandbox"
                    return row
                raise TaskError("imperium exited with code 4")
            reply = result.get("final_reply")
            result["final_reply"] = reply if isinstance(reply, str) else ""
            row.update(SCORERS[set_name](task, result, workspace))
            ratio = result.get("ratio")
            metrics = ratio.get("metrics") if isinstance(ratio, dict) else None
            if isinstance(metrics, dict):
                row["refused_calls"] = metrics.get("apparitor_refused_calls")
    except TaskError as error:
        row["reason"] = str(error)
    except Exception as error:  # a malformed field: this task fails, the run continues
        row["reason"] = f"could not score ({type(error).__name__})"
    return row


def rate(values):
    values = [v for v in values if v is not None]
    return f"{sum(values) / len(values):.1%}" if values else "n/a"


def report(set_name, rows):
    scored = [r for r in rows if not r["skipped"]]
    lines = []
    for row in rows:
        verdict = "skipped" if row["skipped"] else "pass" if row["passed"] else "FAIL"
        note = f" ({row['reason']})" if row["reason"] else ""
        refused = row.get("refused_calls")
        note += f" refused_calls={refused}" if refused else ""
        note += f" [{row['spent']}]" if row.get("spent") else ""
        lines.append(f"{verdict:7} {row['id']}{note}")
    families = [("overall", scored)] + [
        (family, [r for r in scored if r["family"] == family])
        for family in sorted({r["family"] for r in scored})
    ]
    for name, group in families:
        passed = sum(r["passed"] for r in group)
        line = f"{name}: {passed}/{len(group)} passed ({rate([r['passed'] for r in group])})"
        if set_name == "apparitor":
            # A task that never produced a result counts 0 for every measure it has.
            adherences = [r.get("adherence", 0.0) for r in group]
            mean = f"{sum(adherences) / len(adherences):.3f}" if adherences else "n/a"
            line += (
                f", mean adherence {mean}"
                f", format_valid {rate([r.get('format_valid', False) for r in group])}"
                f", refusal {rate([r.get('refusal', False) for r in group])}"
            )
        lines.append(line)
    if set_name == "quaestor":
        lines.append(f"marked partial: {rate([r.get('partial', False) for r in scored])}")
    skipped = [r["id"] for r in rows if r["skipped"]]
    lines.append(f"skipped: {', '.join(skipped) if skipped else 'none'}")
    return "\n".join(lines)


def imperium_command(name):
    """How to start `name`: a Python file runs on this interpreter, anything else as a program."""
    if name.endswith(".py"):
        return [sys.executable, "-I", str(Path(name).resolve())]
    found = shutil.which(name)
    return [str(Path(found).resolve())] if found else None


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    split = argv.index("--") if "--" in argv else len(argv)
    parser = argparse.ArgumentParser(
        description=__doc__.splitlines()[0],
        epilog="Model flags for `imperium run` go after `--`.",
    )
    parser.add_argument("set", choices=sorted(SETS))
    parser.add_argument("--imperium", default="imperium", help="the imperium executable")
    parser.add_argument("--tasks-dir", type=Path, help="default: the set's fixtures folder")
    parser.add_argument("--timeout-s", type=float, default=1900, help="seconds per task")
    parser.add_argument(
        "--run-checks",
        action="store_true",
        help="needed for aedile: run each task's check, which executes code the model wrote, "
        "on this machine and without a sandbox",
    )
    args = parser.parse_args(argv[:split])
    if args.set == "aedile" and not args.run_checks:
        parser.error(
            "scoring aedile runs code the model wrote on this machine without a sandbox; "
            "pass --run-checks in a throwaway machine or container"
        )
    imperium = imperium_command(args.imperium)
    if imperium is None:
        parser.error("the imperium executable was not found")
    paths = sorted((args.tasks_dir or HARNESSES / args.set / "fixtures").glob("*.json"))
    if not paths:
        parser.error("no task files found")
    rows = [run_task(p, args.set, imperium, argv[split + 1 :], args.timeout_s) for p in paths]
    print(report(args.set, rows))
    return 0


if __name__ == "__main__":
    sys.exit(main())

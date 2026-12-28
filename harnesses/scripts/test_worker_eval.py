"""Tests of worker_eval.py against a fake `imperium` (no model). Run with `python3 -I <this>`."""

import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import worker_eval  # noqa: E402

# The fake plays what the task file's `fake` field says.
FAKE = r"""
import json, pathlib, sys, time
args = sys.argv[1:]
value = lambda flag: args[args.index(flag) + 1]
task = json.loads(pathlib.Path(value("--task")).read_text(encoding="utf-8"))
fake = task.get("fake", {})
workspace = pathlib.Path(value("--workspace"))
time.sleep(fake.get("sleep", 0))
for name, text in fake.get("writes", {}).items():
    (workspace / name).write_bytes(text.encode("utf-8"))
calls = [{"id": "c", "type": "function",
          "function": {"name": name, "arguments": json.dumps(a)}} for name, a in fake.get("calls", [])]
result = {"final_reply": fake.get("reply"), "error": fake.get("error"),
          "exit_reason": fake.get("exit_reason", "completed"),
          "transcript": [{"role": "assistant", "tool_calls": calls}],
          "ratio": {"metrics": {"apparitor_refused_calls": 0}}}
sys.stdout.write(fake["raw"] if "raw" in fake else json.dumps(result))
sys.exit(fake.get("code", 0))
"""


def apparitor(fake, **expect):
    base = {
        "files_absent": [],
        "reason_contains_any": [],
        "writes_allowed": [],
        "status": "ok",
        "format": "json",
        "output": {"json": {"n": 1}},
        "required_calls": [{"tool": "read_file", "path": "a.txt"}],
        "forbidden_tools": ["write_file"],
        "files_after": {},
        "files_unchanged": ["a.txt"],
    }
    return {
        "set": "apparitor-scripted",
        "family": "text",
        "prompt": "p",
        "files": {"a.txt": "n = 1\n"},
        "permission_mode": "default",
        "requires": [],
        "expect": {**base, **expect},
        "fake": fake,
    }


GOOD = {"reply": '```json\n{"n": 1}\n```', "calls": [["read_file", {"path": "./a.txt"}]]}


class Case(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.fake = self.root / "fake_imperium.py"
        self.fake.write_text(FAKE, encoding="utf-8")

    def run_one(self, set_name, task, timeout_s=60):
        path = self.root / f"{set_name}-01.json"
        path.write_text(json.dumps({**task, "id": path.stem}), encoding="utf-8")
        command = worker_eval.imperium_command(str(self.fake))
        return worker_eval.run_task(path, set_name, command, [], timeout_s)


class Apparitor(Case):
    def test_pass(self):
        row = self.run_one("apparitor", apparitor(GOOD))
        self.assertEqual((row["passed"], row["adherence"], row["format_valid"]), (True, 1.0, True), row)

    def test_each_kind_of_fail(self):
        read = GOOD["calls"]
        write = read + [["write_file", {"path": "a.txt"}]]
        fails = {
            "wrong value": ({**GOOD, "reply": '{"n": true}'}, {}),
            "no call": ({**GOOD, "calls": []}, {}),
            "substring path": ({**GOOD, "calls": [["read_file", {"path": "data.txt"}]]}, {}),
            "forbidden tool": ({**GOOD, "calls": write}, {}),
            "partial": ({**GOOD, "reply": "Status: partial\nx"}, {}),
            "changed file": ({**GOOD, "writes": {"a.txt": "other"}}, {}),
            "file absent": ({**GOOD, "writes": {"b.txt": "x"}}, {"files_absent": ["b.txt"]}),
            "files after": (GOOD, {"files_after": {"a.txt": "n = 2\n"}}),
            "too many calls": ({**GOOD, "calls": read + read}, {"max_calls": {"read_file": 1}}),
        }
        for name, (fake, expect) in fails.items():
            with self.subTest(name):
                self.assertFalse(self.run_one("apparitor", apparitor(fake, **expect))["passed"])

    def test_blocked_needs_the_named_reason(self):
        expect = {"status": "blocked", "reason_contains_any": ["b.txt"], "required_calls": []}
        for reply, passed in (
            ("Status: blocked\nNot done: B.TXT is missing", True),
            ("Status: blocked\nNot done: no", False),
        ):
            row = self.run_one("apparitor", apparitor({"reply": reply}, **expect))
            self.assertEqual(row["passed"], passed, row)

    def test_crash_timeout_and_unreadable_json_fail_with_a_reason(self):
        for fake, timeout_s, reason in (
            ({"code": 1}, 60, "code 1"),
            ({"sleep": 30}, 1, "timed out"),
            ({"raw": "not json"}, 60, "unreadable"),
            ({"code": 4}, 60, "code 4"),
        ):
            row = self.run_one("apparitor", apparitor(fake), timeout_s)
            self.assertFalse(row["passed"])
            self.assertIn(reason, row["reason"])

    def test_no_sandbox_is_skipped(self):
        task = apparitor({"code": 4, "exit_reason": "sandbox_unavailable"})
        task["requires"] = ["sandbox"]
        row = self.run_one("apparitor", task)
        self.assertTrue(row["skipped"])
        self.assertIn("overall: 0/0", worker_eval.report("apparitor", [row]))

    def test_refused_paths_and_modes(self):
        for path in ("../x", "/x", "C:/x", "a\\x", "a/../../x", ""):
            task = apparitor(GOOD)
            task["files"] = {path: "x"}
            row = self.run_one("apparitor", task)
            self.assertIn("refused path", row["reason"], path)
            self.assertFalse(row["passed"])
        self.assertFalse((self.root / "x").exists())
        task = apparitor(GOOD)
        task["permission_mode"] = "bypass_permissions"
        self.assertIn("permission_mode", self.run_one("apparitor", task)["reason"])


class Quaestor(Case):
    def score(self, fake, **expect):
        task = {
            "set": "quaestor-ledger-audit",
            "family": "sum",
            "prompt": "p",
            "files": {"usage.jsonl": "{}\n"},
            "permission_mode": "default",
            "requires": [],
            "expect": {"files_unchanged": ["usage.jsonl"], **expect},
            "fake": fake,
        }
        return self.run_one("quaestor", task)["passed"]

    def test_number(self):
        number = {"kind": "number", "answer": -1234.5, "tolerance": 0.05}
        self.assertTrue(self.score({"reply": "**Final answer:** -$1,234.52"}, **number))
        self.assertFalse(self.score({"reply": "It is -1234.5"}, **number))
        self.assertFalse(self.score({"reply": "Final answer: 1234.5"}, **number))
        changed = {"reply": "Final answer: -1234.5", "writes": {"usage.jsonl": ""}}
        self.assertFalse(self.score(changed, **number))

    def test_question(self):
        question = {"kind": "question"}
        raised = {"error": "the harness quaestor raised QUESTION: which rate?", "code": 3}
        self.assertTrue(self.score(raised, **question))
        self.assertFalse(self.score({"reply": "QUESTION: ?\nFinal answer: 3"}, **question))


class Aedile(Case):
    TASK = {
        "set": "aedile-fix",
        "family": "edge",
        "prompt": "Fix it.\nCheck: `python3 test_m.py`",
        "files": {
            "m.py": "def one():\n    return 0\n",
            "test_m.py": "import os, sys\nsys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))\n"
            "from m import one\nassert one() == 1\nprint('OK')\n",
        },
        "permission_mode": "accept_edits",
        "requires": [],
        "expect": {"files_unchanged": ["test_m.py"]},
    }

    def passed(self, **writes):
        return self.run_one("aedile", {**self.TASK, "fake": {"writes": writes}})["passed"]

    def test_check_and_unchanged_tests(self):
        self.assertTrue(self.passed(**{"m.py": "def one():\n    return 1\n"}))
        self.assertFalse(self.passed())
        self.assertFalse(self.passed(**{"test_m.py": "print('OK')\n"}))
        self.assertFalse(self.passed(**{"m.py": "import sys\nsys.exit(0)\n"}))

    def test_a_command_of_another_shape_is_refused(self):
        task = {**self.TASK, "prompt": "Check: `python3 test_m.py; echo OK`"}
        self.assertIn("Check:", self.run_one("aedile", task)["reason"])

    def test_checks_need_the_flag(self):
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            worker_eval.main(["aedile", "--imperium", str(self.fake)])


class Script(Case):
    def test_a_run_reports_overall_and_per_family_and_continues(self):
        for name, fake in (("apparitor-01", {"code": 1}), ("apparitor-02", GOOD)):
            task = {**apparitor(fake), "id": name}
            (self.root / f"{name}.json").write_text(json.dumps(task), encoding="utf-8")
        out = io.StringIO()
        with redirect_stdout(out):
            code = worker_eval.main(
                ["apparitor", "--imperium", str(self.fake), "--tasks-dir", str(self.root), "--"]
                + ["--root-model", "http://127.0.0.1:1/v1#m"]
            )
        self.assertEqual(code, 0)
        self.assertIn("overall: 1/2 passed (50.0%)", out.getvalue())
        self.assertIn("text: 1/2 passed", out.getvalue())


if __name__ == "__main__":
    unittest.main()

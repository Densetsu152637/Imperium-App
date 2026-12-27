// The review pane's evidence (src/review/evidence.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent } from "@imperium/protocol";

import { evidenceText, readingGuide, screenshots, sessionChecks, withExpected } from "../src/review/evidence.ts";

const event = (fields: object) => ({ agent_id: "root", event: fields }) as AgentEvent;
const start = (call_id: string, summary: string, tool = "run_command") => event({ type: "tool_started", call_id, tool, summary });
const finish = (call_id: string, output: string) => event({ type: "tool_finished", call_id, ok: true, output });

test("checks carry their exit status; denied and background runs are not run", () => {
  const history = [
    start("1", "run `cargo test`"),
    finish("1", "exit code 101\nfailed"),
    start("2", "run `pnpm lint`"),
    finish("2", "denied by a rule"),
    start("3", "run `pytest` in the background"),
    finish("3", "started"),
    start("4", "run `ls`"),
    finish("4", "exit code 0"),
  ];
  assert.deepEqual(sessionChecks(history), [
    { command: "cargo test", code: 101, status: "failed" },
    { command: "pnpm lint", status: "not run" },
    { command: "pytest", status: "not run" },
  ]);
});

test("a check before the last file change is stale", () => {
  const history = [start("1", "run `make test`"), finish("1", "exit code 0"), start("2", "edit a", "edit_file")];
  assert.equal(sessionChecks(history)[0]?.status, "stale");
});

test("expected checks that never ran are listed", () => {
  const listed = withExpected([{ command: "cargo test", status: "passed", code: 0 }], ["src/a.rs"]);
  assert.deepEqual(listed.slice(1), [
    { command: "cargo clippy", status: "not run" },
    { command: "cargo fmt", status: "not run" },
  ]);
});

test("screenshots are only for UI changes, and never in the text", () => {
  const history = [event({ type: "browser_view", screenshot: "AAA" }), event({ type: "browser_view", screenshot: "BBB" })];
  assert.equal(screenshots(history, ["a.rs"]), null);
  assert.deepEqual(screenshots(history, ["a.tsx"]), { first: "AAA", last: "BBB" });
  assert.deepEqual(screenshots([], ["a.css"]), { first: null, last: null });
  assert.ok(!evidenceText([], []).includes("AAA"));
});

test("sensitive files read first and tests, docs and generated files last", () => {
  const files = ["docs/a.md", "src/big.rs", "src/auth.rs", ".github/workflows/x.yml", "src/small.rs"].map((path) => ({ path, lines: path.includes("big") ? 90 : 5 }));
  assert.deepEqual(
    readingGuide(files).map((file) => file.path),
    [".github/workflows/x.yml", "src/auth.rs", "src/big.rs", "src/small.rs", "docs/a.md"],
  );
});

test("a command cannot break out of the markdown", () => {
  const text = evidenceText([{ command: "echo ``` @team\n# x", status: "passed", code: 0 }], []);
  assert.ok(text.includes("````text\npassed (exit 0): echo ``` @team # x\n````"));
});

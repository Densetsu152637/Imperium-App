// node --test scripts/eval/harness-live.test.mjs (no model, no daemon)
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import { CASES, judge, parseArgs, report, runAll, runArguments } from "./harness-live.mjs";

const ENDPOINT = "http://127.0.0.1:8080/v1#small-model";
const options = parseArgs(["--endpoint", ENDPOINT]);

function passing(testCase) {
  return {
    exit_reason: "completed",
    error: null,
    harness: { name: `user:${testCase.root}` },
    subagent_harness: testCase.worker ? { name: `user:${testCase.worker}`, forced: true } : null,
    subagents: testCase.worker ? [{ brief: "Check: `x`", ok: true }] : [],
    sandbox: { available: true, backend: "bwrap" },
    engine: { imperium_version: "1.0.0" },
  };
}

const worker = (name) => CASES.find((c) => c.worker === name);

test("emperor and consul are roots; the other three are subagent harnesses", () => {
  assert.deepEqual(
    CASES.map((c) => [c.root, c.worker ?? null]),
    [
      ["emperor", null],
      ["consul", null],
      ["emperor", "aedile"],
      ["emperor", "apparitor"],
      ["emperor", "quaestor"],
    ],
  );
  const args = runArguments(worker("quaestor"), options, "w").join(" ");
  assert.match(args, /--mode code --harness emperor --model-alias princeps=root/);
  assert.match(args, /--subagent-harness user:quaestor --force-subagent-harness/);
  assert.match(args, /--permission-mode default/);
});

test("only an endpoint on this machine is accepted", () => {
  for (const url of ["http://example.com/v1", "http://127.0.0.1.example.com/v1", "file:///x"]) {
    assert.throws(() => parseArgs(["--endpoint", `${url}#m`]), /this machine/);
  }
  assert.throws(() => parseArgs(["--endpoint", "http://localhost/v1"]), /usage/);
  assert.ok(parseArgs(["--endpoint", "http://[::1]:1/v1#m"]));
});

test("a failed run, a wrong harness or a missing subagent fails", () => {
  const testCase = worker("apparitor");
  assert.deepEqual(judge(testCase, 0, passing(testCase)).failures, []);
  const broken = [
    { exit_reason: "timeout" },
    { error: "boom" },
    { harness: { name: "native" } },
    { subagent_harness: null },
    { subagents: [] },
    { subagents: [{ ok: false }] },
  ];
  for (const change of broken) {
    const verdict = judge(testCase, 0, { ...passing(testCase), ...change });
    assert.equal(verdict.failures.length, 1, JSON.stringify(change));
  }
  assert.equal(judge(testCase, 3, passing(testCase)).failures.length, 1);
  assert.equal(judge(testCase, 1, null).failures.length, 1);
});

test("without the Linux sandbox, Aedile's check is not verified rather than passed", () => {
  const testCase = worker("aedile");
  const result = { ...passing(testCase), sandbox: { available: false, backend: null } };
  result.subagents = [{ brief: "Check: `x`", ok: false }];
  const verdict = judge(testCase, 0, result);
  assert.deepEqual(verdict.failures, []);
  assert.equal(verdict.notVerified.length, 1);
});

test("the runs share a throwaway home with ratio on, and the daemon is stopped", () => {
  const homes = new Set();
  const calls = [];
  const rows = runAll(options, (_command, args, env) => {
    calls.push(args);
    homes.add(env.IMPERIUM_HOME);
    const config = readFileSync(join(env.IMPERIUM_HOME, "config.toml"), "utf8");
    assert.match(config, /\[ratio\]\nenabled = true/);
    const testCase = CASES[calls.length - 1];
    return { status: 0, stdout: testCase ? JSON.stringify(passing(testCase)) : "" };
  });
  assert.deepEqual(calls.at(-1), ["daemon", "stop"]);
  assert.equal(homes.size, 1);
  assert.equal(existsSync([...homes][0]), false);
  assert.ok(rows.every((r) => r.failures.length === 0));

  const text = report(rows, { buildCommit: "abc", model: "/models/small.gguf" });
  assert.match(text, /Build commit: abc/);
  assert.match(text, /Model: small\.gguf/);
  assert.match(text, /\| quaestor \| passed \| [0-9a-f]{64} \|/);
  assert.doesNotMatch(text, /127\.0\.0\.1|\/models\//);
});

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  buildRecord, corePacks, findPacks, loadSets, makeHome, measureLatency, runArgs, runArms,
  unsupportedKeys,
} from "./lookup-eval.mjs";
import { MINIMUM, checkRecord, isCorrect, judge, lookupCalls, pairedLowerBound } from "./score.mjs";

const lock = fs.readFileSync(new URL("../../packs/lookup.lock", import.meta.url), "utf8");

// `right` ones followed by zeros.
const bits = (n, right) => "1".repeat(right) + "0".repeat(n - right);

function fake({ n = 100, control = 50, without = 50, withRight = 80, calls = 0, warm = 100, errors = 0 } = {}) {
  const arm = (right) => ({ definition: bits(n, right), signature: bits(n, right), control_calls: "" });
  const arms = { without: arm(without), with: arm(withRight) };
  arms.with.control_calls = bits(control, calls);
  const latency = { reference: { warm_median_ms: warm, cold_ms: 900 }, ci: { warm_median_ms: 200, cold_ms: 1200 } };
  return { arms, latency, errors };
}

test("the committed sets are large enough, unique and keyed", () => {
  const sets = loadSets();
  for (const [kind, least] of Object.entries(MINIMUM)) {
    assert.ok(sets[kind].length >= least, kind);
    assert.equal(new Set(sets[kind].map((i) => i.term)).size, sets[kind].length, kind);
    for (const item of sets[kind]) {
      assert.ok(item.keys?.length && item.keys.every((k) => k.trim()), item.term);
      assert.ok(!item.prompt.includes("{") || kind === "control", item.prompt);
    }
  }
  const names = corePacks(lock).map((p) => p.name);
  for (const item of [...sets.definition, ...sets.signature]) assert.ok(names.includes(item.pack), item.term);
});

test("scoring is deterministic", () => {
  assert.ok(isCorrect("definition", "It means Being  present\neverywhere.", ["being present everywhere"]));
  assert.ok(!isCorrect("definition", "rare", ["being present everywhere"]));
  assert.ok(isCorrect("signature", "```rust\npub fn len( &self ) -> usize\n```", ["fn len(&self) -> usize"]));
  assert.ok(!isCorrect("signature", "fn len(&self) -> u32", ["fn len(&self) -> usize"]));
  assert.ok(isCorrect("control", "The answer is 42.", ["42"]));
  assert.ok(!isCorrect("control", "142", ["42"]));
  const call = (name, args) => ({ tool_calls: [{ function: { name, arguments: args } }] });
  assert.equal(lookupCalls([call("mcp__imperium_lookup__lookup", "{}")]), 1);
  assert.equal(lookupCalls([call("call_tool", '{"name":"mcp__imperium_lookup__lookup"}')]), 1);
  assert.equal(lookupCalls([call("tool_search", "{}"), { content: "lookup" }]), 0);
});

test("a good run passes and the bound is reproducible", () => {
  assert.equal(judge(fake()).verdict, "pass");
  const a = bits(100, 50).split("").map(Number);
  const b = bits(100, 80).split("").map(Number);
  assert.equal(pairedLowerBound(a, b), pairedLowerBound(a, b));
  assert.ok(pairedLowerBound(a, b) > 0);
});

test("each missed bar is a fail or not shown", () => {
  const verdict = (change) => judge(fake(change)).verdict;
  assert.equal(verdict({ n: 99, withRight: 80 }), "not shown");
  assert.equal(verdict({ control: 49 }), "not shown");
  assert.equal(verdict({ without: 50, withRight: 50 }), "fail");
  assert.equal(verdict({ without: 50, withRight: 59 }), "fail");
  assert.equal(verdict({ calls: 8 }), "fail");
  assert.equal(verdict({ calls: 7 }), "pass");
  assert.equal(verdict({ warm: 500 }), "fail");
  assert.equal(verdict({ errors: 1 }), "not shown");
  // A gain of 11 points whose interval reaches 0: half better, half worse.
  const noisy = fake();
  noisy.arms.without.definition = "1".repeat(39) + "0".repeat(61);
  noisy.arms.with.definition = "0".repeat(39) + "1".repeat(50) + "0".repeat(11);
  assert.equal(judge(noisy).verdict, "not shown");
});

test("the record holds what the check needs and a changed verdict is refused", () => {
  const packs = [{ name: "wordnet", version: "3.1", sha256: "a".repeat(64), file: "x" }];
  const record = buildRecord({ model: "m", packs, ...fake() });
  assert.deepEqual(checkRecord(JSON.parse(JSON.stringify(record))), []);
  assert.equal(record.lookup_schema, 1);
  assert.equal(record.packs[0].file, undefined);
  assert.notDeepEqual(checkRecord({ ...record, verdict: "fail" }), []);
  assert.notDeepEqual(checkRecord({ ...record, packs: [] }), []);
});

test("only the with arm offers lookup, and a wrong tool list stops the run", async () => {
  const options = { rootModel: "http://127.0.0.1:1/v1", model: "m" };
  assert.ok(runArgs(options, "h", "p", "with").includes("lookup=true"));
  assert.ok(!runArgs(options, "h", "p", "without").includes("lookup=true"));
  const sets = { definition: [{ prompt: "d", keys: ["yes"] }], signature: [], control: [{ prompt: "c" }] };
  const tool = { function: { name: "mcp__imperium_lookup__lookup" } };
  const reply = async (_, arm) => ({
    exit_reason: "completed", tools: arm === "with" ? [tool] : [], final_reply: arm === "with" ? "yes" : "no",
  });
  const { arms, errors } = await runArms(sets, reply);
  assert.equal(arms.with.definition, "1");
  assert.equal(arms.without.definition, "0");
  assert.equal(arms.with.control_calls, "0");
  assert.equal(errors, 0);
  await assert.rejects(runArms(sets, async () => ({ exit_reason: "completed", tools: [] })));
});

test("latency is one cold call, one warm-up, then the median", async () => {
  let clock = 0;
  const costs = [900, 800, 10, 30, 20];
  const server = { lookup: async () => { clock += costs.shift(); } };
  const measured = await measureLatency(server, ["a", "b", "c"], () => clock);
  assert.deepEqual(measured, { warm_median_ms: 20, cold_ms: 900, calls: 3 });
});

test("a key no passage holds is reported, and packs install into a temporary home", async (t) => {
  const passages = (text) => ({ structuredContent: { passages: [{ text }] } });
  const sets = { definition: [{ term: "a", keys: ["found"] }], signature: [{ term: "b", keys: ["fn b()"] }] };
  const missing = await unsupportedKeys({ lookup: async () => passages("it is found") }, sets);
  assert.deepEqual(missing, ["signature: b"]);

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lookup-eval-test-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const { name, version } of corePacks(lock)) {
    fs.mkdirSync(path.join(dir, "built", name, version), { recursive: true });
    fs.writeFileSync(path.join(dir, "built", name, version, "pack.db"), name);
  }
  const packs = findPacks(path.join(dir, "built"), lock);
  makeHome(path.join(dir, "home"), packs);
  const state = JSON.parse(fs.readFileSync(path.join(dir, "home/data/lookup/state.json"), "utf8"));
  assert.deepEqual(Object.keys(state.packs).sort(), packs.map((p) => p.name).sort());
  assert.throws(() => findPacks(dir, lock));
});

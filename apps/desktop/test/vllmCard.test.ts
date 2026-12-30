// The vLLM card of the Local models page (VllmCard.tsx, vllm.ts): what it shows in each state,
// and that nothing starts or is removed before the confirmation.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { lacksVllm, removalFlow, setupFlow, vllmView, withJob, type VllmCall } from "../src/models/local/vllm.ts";

const src = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");
const card = src("models/local/VllmCard.tsx");

const mode = (name: "venv" | "docker" | "wsl", reason?: string) => ({ mode: name, allowed: !reason, ...(reason ? { reason } : {}) });
const status = (over: Record<string, unknown> = {}) => ({
  managed: null,
  launch: "the command vllm",
  modes: [mode("venv"), mode("docker"), mode("wsl", "--wsl is for Windows")],
  restart_needed: false,
  ...over,
});
const managed = { mode: "venv" as const, version: "1.2.3", present: true };

/** A fake daemon call that records what it was asked. */
function fake() {
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const plan = { mode: "venv", version: "1.2.3", lines: ["downloads about 10 to 15 GiB"], hash: "abc" };
  const call = (async (method: string, params: unknown) => {
    calls.push({ method, params: params as Record<string, unknown> });
    return method === "runtime.vllm_setup" ? { plan, started: false } : { would_remove: "Removes the managed vLLM 1.2.3", removed: false };
  }) as VllmCall;
  return { calls, call };
}

test("a machine that cannot run vLLM gets the reasons once each and nothing to do", () => {
  const off = "setting up vLLM is refused while local models are off";
  const view = vllmView(status({ modes: [mode("venv", off), mode("docker", off), mode("wsl", "not Windows")] }));
  assert.deepEqual(view, { kind: "unusable", reasons: [off, "not Windows"] });
});

test("only the allowed modes are offered", () => {
  assert.deepEqual(vllmView(status()), { kind: "offer", modes: ["venv", "docker"] });
});

test("running, failed and set-up states are told apart", () => {
  const running = withJob(status(), { state: "running", step: "installing vLLM", line: "torch" });
  assert.deepEqual(vllmView(running), { kind: "running", step: "installing vLLM", line: "torch" });
  const failed = withJob(status(), { state: "failed", step: "checking uv", error: "uv is not installed", line: "a\nb" });
  assert.deepEqual(vllmView(failed), {
    kind: "failed",
    step: "checking uv",
    error: "uv is not installed",
    lines: "a\nb",
    modes: ["venv", "docker"],
  });
  assert.deepEqual(vllmView(status({ managed })), { kind: "installed", managed });
  const done = withJob(status({ managed }), { state: "done", step: "vLLM 1.2.3 is set up" });
  assert.equal(vllmView(done).kind, "installed");
});

test("an older daemon without the method is recognised, another failure is not", () => {
  assert.equal(lacksVllm({ code: -32601, message: "unknown method" }), true);
  assert.equal(lacksVllm({ code: -32602, message: "bad params" }), false);
  assert.equal(lacksVllm(new Error("no connection")), false);
});

test("setup shows the plan first; Cancel starts nothing", async () => {
  const { calls, call } = fake();
  const flow = setupFlow(call);
  const plan = await flow.ask("venv");
  assert.deepEqual(plan.lines, ["downloads about 10 to 15 GiB"]);
  flow.cancel();
  await flow.confirm();
  assert.deepEqual(calls, [{ method: "runtime.vllm_setup", params: { mode: "venv", approved: false } }]);
});

test("confirming sends the hash of the plan shown, once", async () => {
  const { calls, call } = fake();
  const flow = setupFlow(call);
  await flow.confirm();
  assert.equal(calls.length, 0, "nothing was shown, so nothing starts");
  await flow.ask("venv");
  await flow.confirm();
  await flow.confirm();
  assert.deepEqual(calls.slice(1), [{ method: "runtime.vllm_setup", params: { mode: "venv", approved: true, plan_hash: "abc" } }]);
});

test("removal asks first and names what is deleted; only the confirmation removes", async () => {
  const { calls, call } = fake();
  const flow = removalFlow(call);
  assert.match(await flow.ask(), /Removes the managed vLLM 1\.2\.3/);
  flow.cancel();
  assert.equal(await flow.confirm(), null);
  await flow.ask();
  await flow.confirm();
  assert.deepEqual(
    calls.map((sent) => sent.params.approved),
    [false, false, true],
  );
});

test("the card lists every plan line, announces the step and offers Try again and Restart now", () => {
  assert.match(card, /plan\.lines\.map/);
  assert.match(card, /role="status">\s*\{view\?\.kind === "running" \? view\.step/);
  assert.match(card, /view\.lines && <pre/);
  assert.match(card, /Try again/);
  assert.match(card, /Restart now/);
  assert.match(card, /<p>\{removal\}<\/p>/);
});

test("a server shows the state without buttons, an older daemon nothing", () => {
  assert.match(card, /const onServer = client\.daemon\?\.server === true/);
  assert.match(card, /!onServer && !plan && \(/);
  assert.match(card, /!onServer && !plan && view\.modes\.length/);
  assert.match(card, /!onServer && removal === null/);
  assert.match(card, /if \(missing\) return null/);
  // Setup and removal are the user's own calls; status uses the window's connection.
  assert.match(card, /userCaller\.call<T>\(method, params\)/);
  assert.match(card, /client\.call<RuntimeVllmResult>\("runtime\.vllm_status"/);
});

test("the Local models page holds the vLLM card, with local models off too", () => {
  const overview = src("models/local/LocalOverview.tsx");
  assert.equal(overview.match(/<VllmCard client=\{client\}/g)?.length, 2);
});

test("on a server the card says who manages vLLM", () => {
  assert.match(card, /its owner manages it there/);
});

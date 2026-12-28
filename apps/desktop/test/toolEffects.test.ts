// What an approval card says of a harness's own tools before the user answers
// (src/sessions/toolEffects.ts, drawn by the Approvals panel). Run with `pnpm test`.

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";

import type { HarnessesCheckParams, HarnessesCheckResult, HarnessInfo, HarnessTool } from "@imperium/protocol";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { agentEffects, approvalEffects, effectsFor, effectsKey, effectsReader, effectWords, toolEffects, toRead, type ToolEffects } from "../src/sessions/toolEffects.ts";
import { waitingItems } from "../src/sessions/waiting.ts";

// Node strips types but does not compile JSX: the shared components' own hook does.
register("../../../packages/ui/test/tsx-hooks.mjs", import.meta.url);
const { ApprovalsPanel } = await import("../src/panels/ApprovalsPanel.tsx");

const harness: HarnessInfo = { name: "user:tooled", closure_hash: "aaa" };
const note: HarnessTool = { name: "ratio__tooled__note", description: "Keeps a line.", effects: ["tools.call_tool"], named_tools: ["write_file"] };
const echo: HarnessTool = { name: "ratio__tooled__echo", description: "", effects: [], named_tools: [] };

const checked = (changes: Partial<HarnessesCheckResult> = {}): HarnessesCheckResult => ({
  ok: true,
  harness,
  has_turn: true,
  effects: ["tools.call_tool", "model.chat"],
  tools: [note, echo],
  diagnostics: null,
  notices: [],
  ...changes,
});

const approval = { id: 1, kind: "tool", summary: "write_file in session s1: write notes.txt", requested_at: "2026-01-01T00:00:00Z" };

const panel = (effects?: ToolEffects): string =>
  renderToStaticMarkup(createElement(ApprovalsPanel, { approvals: [approval], items: waitingItems({}, [approval]), onOpenSession: () => {}, onSessionRespond: () => {}, onSessionAlwaysAllow: () => {}, onSessionAnswer: () => {}, onRespond: () => {}, onDismiss: () => {}, effectsOf: () => effects }));

test("the card says what each tool can do, above its buttons", () => {
  const html = panel(toolEffects(harness, "ask", checked()));
  assert.match(html, /<strong>ratio__tooled__note<\/strong> can run write_file and any other tool the session allows/);
  assert.match(html, /<strong>ratio__tooled__echo<\/strong> can only compute/);
  assert.match(html, /permission mode: Ask every time/);
  assert.ok(html.indexOf("ratio__tooled__echo") < html.indexOf("<button"), html);
});

test("a harness that changed or does not read is said to be unknown, never harmless", () => {
  const changed = panel(toolEffects(harness, "ask", checked({ harness: { ...harness, closure_hash: "bbb" } })));
  assert.match(changed, /is not known: user:tooled changed since this session started/);
  assert.doesNotMatch(changed, /ratio__tooled__note/);
  assert.match(panel(toolEffects(harness, "ask", checked({ ok: false, harness: null, tools: [] }))), /is not known: user:tooled could not be read/);
});

test("a harness without tools, and a request of no harness session, add nothing to the card", () => {
  const plain = panel();
  assert.equal(panel(toolEffects(harness, "ask", checked({ tools: [] }))), plain);
  assert.equal(plain.includes("approval-card-scope"), false);
  assert.ok(plain.includes("Allow") && plain.includes("Deny"));
});

test("effects are read once per closure and authority", async () => {
  const asked: HarnessesCheckParams[] = [];
  const read = effectsReader((params) => {
    asked.push(params);
    return Promise.resolve(checked());
  });
  const session = { session_id: "s1", harness, permission_mode: "ask" } as const;
  const first = await read(session);
  assert.equal(await read({ ...session, session_id: "s2" }), first);
  assert.deepEqual(asked, [{ harness: "user:tooled", test: false, session_id: "s1" }]);
  const wider = await read({ ...session, permission_mode: "full" });
  assert.notEqual(wider?.key, first?.key);
  assert.equal(asked.length, 2);
  // Another closure under the same name: what the first could do is not shown for it.
  const other = await read({ ...session, harness: { ...harness, closure_hash: "ccc" } });
  assert.equal(other?.kind, "unknown");
  assert.equal(asked.length, 3);
});

test("a failed check is unknown and asked again; the native loop is not asked about", async () => {
  const answers = [Promise.reject(new Error("away")), Promise.resolve(checked())];
  const read = effectsReader(() => answers.shift() ?? Promise.reject(new Error("asked too often")));
  const session = { session_id: "s1", harness, permission_mode: "ask" } as const;
  assert.equal((await read(session))?.kind, "unknown");
  assert.equal((await read(session))?.kind, "known");
  assert.equal(await read({ ...session, harness: { name: "native" } }), null);
});

test("effects are put in words, and one with no words is named", () => {
  const words = effectWords({ ...note, effects: ["model.chat", "tools.read_file", "tools.refuse", "weather.set"], named_tools: [] });
  assert.deepEqual(words, ["run read_file", "call models", "weather.set"]);
  assert.deepEqual(effectWords({ ...note, named_tools: [] }), ["run any tool the session allows"]);
});

test("a tool that hands the choice to a model or a name can run any tool of the session", () => {
  const loop = { ...note, effects: ["context.current", "model.loop"] };
  assert.deepEqual(effectWords({ ...loop, named_tools: [] }), ["run any tool the session allows", "call models", "read and change the conversation"]);
  assert.equal(effectWords({ ...loop, named_tools: ["read_file"] })[0], "run read_file and any other tool the session allows");
  for (const effect of ["model.loop", "tools.call_tool", "tools.mcp_call", "tools.dispatch", "tools.dispatch_all"]) {
    assert.equal(effectWords({ ...note, effects: [effect], named_tools: [] })[0], "run any tool the session allows", effect);
  }
});

test("a card finds its session's effects, and says when they are not known yet", () => {
  const session = { session_id: "s1", harness, permission_mode: "ask" } as const;
  const known = toolEffects(harness, "ask", checked());
  const held = new Map([[known.key, known]]);
  assert.equal(effectsFor(session, held), known);
  // Read for another authority or closure: not shown for this one.
  assert.equal(effectsFor({ ...session, permission_mode: "full" }, held)?.kind, "unknown");
  assert.match(panel(effectsFor(session, new Map())), /is not known: user:tooled is still being checked/);
  assert.match(panel(effectsFor(undefined, held)), /is not known: its session is not listed in this window/);
  assert.equal(effectsFor({ ...session, harness: { name: "native" } }, held), undefined);
  assert.notEqual(effectsKey({ name: "user:a" }, "ask"), effectsKey({ name: "user:b" }, "ask"));
});

test("a subagent's card never shows its session's effects, only that its own are not known", () => {
  const compute = toolEffects(harness, "ask", checked({ tools: [echo] }));
  const says = /is not known: a subagent can run a harness of its own/;
  // The session's own harness: the native loop, one that declares no tool, and one with a harmless tool.
  for (const main of [undefined, toolEffects(harness, "ask", checked({ tools: [] })), compute]) {
    const card = (agent_id?: string) => panel(approvalEffects({ ...approval, session_id: "s1", agent_id }, () => main));
    assert.match(card("task-1"), says);
    assert.doesNotMatch(card("task-1"), /only compute/);
    assert.match(card(), says, "a request that does not name its agent");
    assert.equal(card("root"), panel(main));
    assert.equal(agentEffects("task-1", main)?.kind, "unknown");
    assert.equal(agentEffects("root", main), main);
  }
  assert.equal(approvalEffects(approval, () => compute), undefined, "a request of no session");
});

test("the open session and those with a waiting approval are read, again for each new request", () => {
  type Known = Parameters<typeof toRead>[0];
  const state = (id: string, entries: unknown[] = []) => ({ summary: { session_id: id, harness, permission_mode: "ask" }, entries });
  const sessions = { s1: state("s1"), s2: state("s2"), s3: state("s3") } as unknown as Known;
  const waiting = { ...approval, session_id: "s2" };
  const first = toRead(sessions, "s1", [waiting, { ...approval, id: 2, session_id: "s3", withdrawn: "late" }, { ...approval, id: 3, session_id: "gone" }]);
  assert.deepEqual(first.sessions.map((session) => session.session_id), ["s1", "s2"]);
  assert.equal(toRead(sessions, "s1", [waiting]).key, toRead(sessions, "s1", [waiting]).key);
  assert.notEqual(toRead(sessions, "s1", [waiting]).key, toRead(sessions, "s1", [waiting, { ...waiting, id: 9 }]).key);
  const asking = { ...sessions, s1: state("s1", [{ kind: "permission", requestId: 7, answered: false }]) } as unknown as Known;
  assert.notEqual(toRead(asking, "s1", []).key, toRead(sessions, "s1", []).key);
});

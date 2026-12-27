// The Team page on recorded results: what leaves with an export, what an import may change, and
// proposals shown as plain text.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { TeamProposals } = await import("../src/settings/TeamProposals.tsx");
const transfer = await import("../src/settings/teamTransfer.ts");
const { DEFAULT_SETTINGS } = await import("../src/settings/settings.ts");

const layout = { sizes: {}, hidden: [], folders: ["/home/me/code"], recentCommands: ["rm"], environment: "e1" } as never;
const settings = { ...DEFAULT_SETTINGS, enabledMods: { m: true }, "imperium.devConnection": "secret" } as never;

const caller = (result: unknown, calls: [string, unknown][]) => ({
  call: <Result>(method: string, params?: unknown): Promise<Result> => {
    calls.push([method, params]);
    return result instanceof Error ? Promise.reject(result) : Promise.resolve(result as Result);
  },
});

const documents = (changes: unknown[]) => ({
  settings: DEFAULT_SETTINGS,
  layout,
  onSettings: (next: unknown) => changes.push(next),
  onLayout: (patch: unknown) => changes.push(patch),
});

test("an export carries only the preferences that may travel", () => {
  const sent = JSON.stringify(transfer.desktopPersonal(settings, layout));
  for (const kept of ["enabledMods", "autoStartDaemon", "updateIntervalDays", "folders", "recentCommands", "devConnection", "/home/me"]) {
    assert.ok(!sent.includes(kept), kept);
  }
  assert.ok(sent.includes("theme"));
});

test("an import changes only listed fields and skips a reserved shortcut", async () => {
  const changes: Record<string, unknown>[] = [];
  const desktop = { settings: { enabledMods: { x: true }, autoStartDaemon: false, theme: "dark", shortcuts: { any: "Mod+Enter" } } };
  const notices = await transfer.importSettings(caller({ proposals: [], notices: [], desktop }, []), "t", documents(changes) as never);
  assert.equal(changes.length, 1);
  assert.deepEqual(changes[0].enabledMods, DEFAULT_SETTINGS.enabledMods);
  assert.equal(changes[0].autoStartDaemon, DEFAULT_SETTINGS.autoStartDaemon);
  assert.equal(changes[0].theme, "dark");
  assert.ok(notices.some((notice) => notice.includes("Mod+Enter")));
});

test("nothing to apply is said, and a refused import changes no document", async () => {
  const changes: unknown[] = [];
  const said = await transfer.importSettings(caller({ proposals: [], notices: [] }, []), "t", documents(changes) as never);
  assert.match(said[0], /Nothing/);
  await assert.rejects(transfer.importSettings(caller(new Error("only the user"), []), "t", documents(changes) as never));
  assert.equal(changes.length, 0);
});

test("accept and decline call the user's methods, and a push previews first", async () => {
  const calls: [string, unknown][] = [];
  await transfer.decide(caller({}, calls), "p1", true);
  await transfer.decide(caller({}, calls), "p2", false);
  await transfer.previewPush(caller({ diff: "" }, calls), "m");
  assert.deepEqual(calls.map(([method]) => method), ["config.accept", "config.decline", "team.push"]);
  assert.deepEqual(calls[2][1], { message: "m", dry_run: true });
  assert.ok(transfer.remoteMoved("the team repository moved since the last pull"));
});

test("a template needs a folder for every slot", () => {
  assert.ok(!transfer.allBound(["a", "b"], { a: "x" }));
  assert.ok(transfer.allBound(["a", "b"], { a: "x", b: "y" }));
});

test("proposal text is shown as plain text", () => {
  const payload = "[click](javascript:alert(1)) <a href=http://x>link</a> **bold**";
  const proposal = { id: "p1", kind: "setting", source: payload, unit: payload, entry_id: "", state: "pending", note: payload, after: payload };
  const markup = renderToStaticMarkup(createElement(TeamProposals, { proposals: [proposal as never], onDecide: () => {} }));
  assert.ok(!markup.includes("<a ") && !markup.includes("<strong>"));
  assert.ok(markup.includes("**bold**"));
});

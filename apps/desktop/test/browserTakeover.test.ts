// The Browser panel's takeover goes only through the app's own commands (sessions/browserTakeover.ts),
// with the session and the action and nothing else.

import assert from "node:assert/strict";
import { test } from "node:test";

import { actInBrowser, controlBrowser, PANE_INTERVAL_MS, PANE_RETRY_MS, watchPane, clearBrowsingData, optOutOfCookies } from "../src/sessions/browserTakeover.ts";

test("taking over and giving back ask the app's browser_control command", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const invoke = async (command: string, args: Record<string, unknown>) => {
    sent.push([command, args]);
    return { view: null };
  };
  await controlBrowser(invoke, "s1", true);
  await controlBrowser(invoke, "s1", false);
  assert.deepEqual(sent, [
    ["browser_control", { session: "s1", user: true }],
    ["browser_control", { session: "s1", user: false }],
  ]);
});

test("an action asks the app's browser_act command and a refusal reaches the panel", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  await actInBrowser(
    async (command, args) => {
      sent.push([command, args]);
      return { view: { url: "https://example.com/", title: "Example", screenshot: "", tabs: [] } };
    },
    "s1",
    { type: "navigate", url: "https://example.com/" },
  );
  assert.deepEqual(sent, [["browser_act", { session: "s1", action: { type: "navigate", url: "https://example.com/" } }]]);
  await assert.rejects(
    actInBrowser(async () => {
      throw new Error("permission denied: only the desktop app can take over or drive a session's browser");
    }, "s1", { type: "reload" }),
    /only the desktop app/,
  );
});

test("the live pane asks one frame at a time, waits after a failure, and says when it ends", async () => {
  const sent: boolean[] = [];
  const frames: string[] = [];
  const pauses: number[] = [];
  let done = () => {};
  const ended = new Promise<void>((resolve) => (done = resolve));
  const stop = watchPane(
    async (command, args) => {
      assert.equal(command, "browser_pane");
      sent.push(args.show as boolean);
      if (!args.show) done();
      if (sent.length === 2) throw new Error("refused");
      return sent.length === 1 ? { frame: "one" } : {};
    },
    "s1",
    (frame) => frames.push(frame),
    async (ms) => {
      pauses.push(ms);
      if (pauses.length === 3) stop();
    },
  );
  await ended;
  assert.deepEqual(sent, [true, true, true, false]);
  assert.deepEqual(frames, ["one"]);
  assert.deepEqual(pauses, [PANE_INTERVAL_MS, PANE_RETRY_MS, PANE_INTERVAL_MS]);
});

test("opting out and clearing go through the app's own commands", async () => {
  const calls: [string, Record<string, unknown>][] = [];
  const invoke = async (command: string, args: Record<string, unknown>) => void calls.push([command, args]);
  await optOutOfCookies(invoke, "s1");
  await clearBrowsingData(invoke);
  assert.deepEqual(calls, [
    ["browser_cookies_opt_out", { session: "s1" }],
    ["browser_clear_data", {}],
  ]);
});

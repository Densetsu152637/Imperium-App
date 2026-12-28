// The session's requests above the composer (src/sessions/requests.ts). Run with `pnpm test`
// (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import type { SessionRequest } from "@imperium/protocol";

import { changeRequest, focusAfterDrop, requestAnnouncement, requestState, requestSummary } from "../src/sessions/requests.ts";

const item = (id: string, state: SessionRequest["state"], note?: string): SessionRequest => ({
  id, state, note, words: `words of ${id}`, created_ms: 1, updated_ms: 1,
});

test("the line counts what is done and says nothing about one answered request", () => {
  const five = ["r1", "r2", "r3", "r4", "r5"].map((id) => item(id, "new"));
  assert.equal(requestSummary(five), "Requests 0 of 5 done");
  assert.equal(requestSummary([item("r1", "done"), item("r2", "waiting"), item("r3", "dropped")]), "Requests 1 of 2 done");
  assert.equal(requestSummary([item("r1", "new")]), "Requests 0 of 1 done");
  assert.equal(requestSummary([item("r1", "done")]), null);
  assert.equal(requestSummary([item("r1", "dropped")]), null);
  assert.equal(requestSummary([]), null);
});

test("focus after a drop goes to the next request, else the one before", () => {
  const items = [item("r1", "new"), item("r2", "dropped"), item("r3", "new")];
  assert.equal(focusAfterDrop(items, "r1"), "r3");
  assert.equal(focusAfterDrop(items, "r3"), "r1");
  assert.equal(focusAfterDrop([item("r1", "new")], "r1"), null);
});

test("states and changes are said in words", () => {
  assert.equal(requestState(item("r1", "waiting", "needs your key")), "Waiting: needs your key");
  assert.equal(requestState(item("r1", "new")), "Open");
  assert.equal(requestAnnouncement({ action: "drop", id: "r1" }, [item("r1", "new")]), "Dropped: words of r1");
  assert.equal(requestAnnouncement({ action: "add", words: "more" }, []), "Added: more");
});

test("a change in a session that reaches further goes on the app's own connection", async () => {
  const sent: string[] = [];
  const connection = (name: string) => ({
    call: async (method: string) => {
      sent.push(`${name}:${method}`);
      return { items: [] } as never;
    },
  });
  const change = { action: "add", words: "more" } as const;
  await changeRequest({ reaches_further: true }, connection("webview"), "s", change, connection("own"));
  await changeRequest({ reaches_further: false }, connection("webview"), "s", change, connection("own"));
  assert.deepEqual(sent, ["own:session.request_update", "webview:session.request_update"]);

  const rust = readFileSync(new URL("../src-tauri/src/runtime_call.rs", import.meta.url), "utf8");
  const native = rust.slice(rust.indexOf("const METHODS:"), rust.indexOf("\n];", rust.indexOf("const METHODS:")));
  assert.ok(native.includes('"session.request_update"'), "the app's own command makes it");
});

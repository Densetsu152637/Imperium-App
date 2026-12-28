import assert from "node:assert/strict";
import { test } from "node:test";

import { decline, trustProject, wasDeclined } from "../src/files/trust.ts";

test("trusting names the daemon and the folder", async () => {
  const calls: unknown[] = [];
  const bridge = { inside: true, invoke: async (command: string, args: Record<string, unknown>) => void calls.push([command, args]) };
  await trustProject("/p", bridge, () => "token");
  assert.deepEqual(calls, [["projects_trust", { path: "/p", daemon: "token" }]]);
});

test("*Not now* is remembered per folder", () => {
  assert.equal(wasDeclined("/a"), false);
  decline("/a");
  assert.equal(wasDeclined("/a"), true);
  assert.equal(wasDeclined("/b"), false);
});

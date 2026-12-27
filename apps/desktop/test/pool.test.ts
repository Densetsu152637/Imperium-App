import assert from "node:assert/strict";
import { test } from "node:test";
import type { PoolPeer, PoolWorker } from "@imperium/protocol";

import { indicatorText, newlyPaired, reachability, revokeQuestion } from "../src/pool/model.ts";

const peer = (change: Partial<PoolPeer> = {}): PoolPeer => ({ id: "aa", name: "Box", serves: false, uses: false, connected: false, paired_at: "2026-01-01T00:00:00Z", ...change });
const worker = (change: Partial<PoolWorker> = {}): PoolWorker => ({ id: "aa", name: "Box", state: "lost", ...change });

test("the header mark shows while worker mode is on, and only then", () => {
  assert.equal(indicatorText(null), null);
  assert.equal(indicatorText({ enabled: false, paused: true }), null);
  assert.equal(indicatorText({ enabled: true, paused: false }), "Worker mode on");
  assert.equal(indicatorText({ enabled: true, paused: true }), "Worker mode paused");
});

test("an unreachable worker says so in words; last seen only where the daemon knows it", () => {
  const seen = (at: string) => `<${at}>`;
  assert.equal(reachability(undefined, seen), undefined);
  assert.match(reachability(worker(), seen) ?? "", /^Unreachable/);
  assert.doesNotMatch(reachability(worker(), seen) ?? "", /Last seen/);
  assert.match(reachability(worker({ last_heard: "t" }), seen) ?? "", /Last seen <t>/);
});

test("a finished pairing is the computer that gained the right", () => {
  const before = [peer({ uses: true })];
  assert.deepEqual(newlyPaired(before, before, "serves"), []);
  assert.deepEqual(newlyPaired(before, [peer({ uses: true, serves: true })], "serves").map((found) => found.id), ["aa"]);
});

test("each revoke asks about its own direction", () => {
  assert.match(revokeQuestion("Box", "serves").title, /taking work from Box/);
  assert.match(revokeQuestion("Box", "uses").title, /sending work to Box/);
  assert.match(revokeQuestion("Box", undefined).title, /Unpair Box/);
});

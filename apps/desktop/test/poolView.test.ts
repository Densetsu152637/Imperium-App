import assert from "node:assert/strict";
import { test } from "node:test";

import {
  auditFile,
  machinesOf,
  RELAY_CAPPED,
  RELAY_DISCLOSURE,
  relayMark,
  relayNeedsRemote,
  relayNotBuilt,
  relayText,
  sizeText,
  workerLine,
} from "../src/pool/view.ts";
import { REMOTE_DISCLOSURE } from "../src/settings/remote.ts";

test("a worker's line says its state, then what it says of itself", () => {
  assert.equal(workerLine({ id: "a", name: "Tower", state: "lost" }), "Unreachable");
  const report = { cpu: "x", cpu_cores: 8, memory_mb: 1, gpus: [{ name: "RTX", memory_mb: 24000 }], models: [], load: "busy" as const, available: false, reason: "in use", free_vram_mb: 8192 };
  assert.equal(workerLine({ id: "a", name: "Tower", state: "connected", report }), "Not taking work: in use · load busy · RTX · 8 GB GPU memory free");
  // What a worker said before it was lost is not shown as still true.
  assert.equal(workerLine({ id: "a", name: "Tower", state: "lost", report }), "Unreachable");
});

test("only subagents of another computer have a machine", () => {
  const agents = [{ agent_id: "t1", machine: "Tower" }, { agent_id: "t2" }] as Parameters<typeof machinesOf>[0];
  assert.deepEqual(machinesOf(agents), { t1: "Tower" });
  assert.deepEqual(machinesOf([]), {});
});

test("sizes are short and the exported audit is the entries", () => {
  assert.deepEqual([sizeText(12), sizeText(2048), sizeText(3 * 1024 * 1024)], ["12 B", "2 KB", "3.0 MB"]);
  const entries = [{ id: 1, at: "2026-01-01T00:00:00Z", peer: "Tower", action: "paired", detail: "" }];
  assert.deepEqual(JSON.parse(auditFile(entries)), entries);
});

test("the relay's words: what it keeps as for Away from home, the switch, the cap", () => {
  // Everything after the first sentence is the remote disclosure's, but for what connects.
  const kept = (text: string) => text.slice(text.indexOf("The relay cannot read")).replace("which computer and phone connect", "which computers connect");
  assert.equal(kept(RELAY_DISCLOSURE), kept(REMOTE_DISCLOSURE));
  assert.match(RELAY_CAPPED, /month's relay limit is used up.*local network still works/);
  assert.match(relayText({ on: false }), /relay is off/);
  assert.match(relayText({ on: true }), /relay is on/);
  assert.match(relayNeedsRemote({ on: true, remote_access: false, capped: false }) ?? "", /Away from home/);
  assert.equal(relayNeedsRemote({ on: true, remote_access: true, capped: false }), undefined);
  assert.equal(relayNeedsRemote({ on: false, remote_access: false, capped: false }), undefined);
});

test("only a connected worker reached through the relay is marked", () => {
  const worker = { id: "a", name: "Tower", state: "connected" as const };
  assert.equal(relayMark({ ...worker, path: "relay" }), "Through the relay");
  assert.equal(relayMark({ ...worker, path: "lan" }), undefined);
  assert.equal(relayMark(worker), undefined);
  assert.equal(relayMark({ ...worker, state: "lost", path: "relay" }), undefined);
  assert.equal(relayMark(undefined), undefined);
  const report = { cpu: "x", cpu_cores: 8, memory_mb: 1, gpus: [], models: [], load: "quiet" as const, available: true };
  assert.equal(workerLine({ ...worker, path: "relay", report }), "Takes work · load quiet · through the relay · no GPU");
});

test("a daemon without the relay calls is told from one that failed", () => {
  assert.equal(relayNotBuilt(Object.assign(new Error("pool.relay.status is not available in this build"), { code: -32601 })), true);
  // Inside the app the command rejects with text only.
  assert.equal(relayNotBuilt("imperium-core returned error -32601: pool.relay.status is not available in this build"), true);
  assert.equal(relayNotBuilt(new Error("unknown method: pool.relay.status")), true);
  assert.equal(relayNotBuilt(Object.assign(new Error("the daemon is busy"), { code: -32603 })), false);
});

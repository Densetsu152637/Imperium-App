import assert from "node:assert/strict";
import { test } from "node:test";

import { auditFile, machinesOf, sizeText, workerLine } from "../src/pool/view.ts";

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

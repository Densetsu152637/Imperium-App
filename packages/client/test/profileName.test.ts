// A daemon older than protocol 0.131 knows `harness`, not `profile`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { DaemonClient } from "../src/client.ts";
import type { RpcTransport } from "../src/transport.ts";

test("an older daemon is sent harness and never profile", async () => {
  const sent: unknown[] = [];
  const transport = { call: async (_method: string, params: unknown) => sent.push(params) } as unknown as RpcTransport;
  const client = new DaemonClient(transport);
  for (const minor of [130, 131]) {
    client.daemon = { protocol: { major: 0, minor } } as DaemonClient["daemon"];
    await client.call("session.create", { profile: "consul" });
  }
  assert.deepEqual(sent, [{ harness: "consul" }, { profile: "consul" }]);
});

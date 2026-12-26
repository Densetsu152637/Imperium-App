import assert from "node:assert/strict";
import { test } from "node:test";
import type { McpListResult, McpStatus } from "@imperium/protocol";

import { inventoryRequests, readInventory, testConnector, type InventoryPeer } from "../src/connectors/inventory.ts";

const inventory = (user_file: string): McpListResult => ({
  user_file, servers: [], agents: [], plugins: [], skills: [], problems: [],
});

function peer(label: string, calls: string[], server = false): InventoryPeer {
  return {
    daemon: { server },
    call<Result>(method: string): Promise<Result> {
      calls.push(label + ":" + method);
      return Promise.resolve(inventory(label) as unknown as Result);
    },
  };
}

test("connector inventory uses the native local route only for the matching selected client", async () => {
  const calls: string[] = [];
  const local = peer("local", calls);
  const remote = peer("remote", calls);
  const host = peer("server-mode", calls, true);
  const attached = { client: local, token: "bound-token" };
  const native = async (token: string) => {
    calls.push("native:" + token);
    return inventory("native result");
  };
  assert.equal((await readInventory(local, attached, native)).user_file, "native result");
  assert.equal((await readInventory(local, attached)).user_file, "local");
  assert.equal((await readInventory(remote, attached, native)).user_file, "remote");
  assert.equal((await readInventory(remote, null, native)).user_file, "remote");
  assert.equal((await readInventory(host, { client: host, token: "server" }, native)).user_file, "server-mode");
  assert.deepEqual(calls, ["native:bound-token", "local:mcp.list", "remote:mcp.list", "remote:mcp.list", "server-mode:mcp.list"]);
});

test("native identity refusal falls back to the selected public client without hiding other failures", async () => {
  const calls: string[] = [];
  const client = peer("explicit-peer", calls);
  const attached = { client, token: "non-local" };
  assert.equal((await readInventory(client, attached, async () => null)).user_file, "explicit-peer");
  await assert.rejects(readInventory(client, attached, async () => { throw new Error("native failure"); }), /native failure/);
  assert.deepEqual(calls, ["explicit-peer:mcp.list"]);
});

test("retired requests and stale failures cannot overwrite newer connector inventory", async () => {
  const requests = inventoryRequests();
  const shown: string[] = [];
  const failures: unknown[] = [];
  const show = (result: McpListResult) => shown.push(result.user_file);
  const fail = (reason: unknown) => failures.push(reason);
  const stale = Promise.withResolvers<McpListResult>();
  const first = requests.refresh(() => stale.promise, show, fail);
  requests.retire();
  await requests.refresh(async () => inventory("new daemon"), show, fail);
  stale.reject(new Error("old daemon interrupted"));
  await first;
  const late = Promise.withResolvers<McpListResult>();
  const second = requests.refresh(() => late.promise, show, fail);
  await requests.refresh(async () => inventory("newer listing"), show, fail);
  late.resolve(inventory("previous listing"));
  await second;
  assert.deepEqual(shown, ["new daemon", "newer listing"]);
  assert.deepEqual(failures, []);
});

const connected: McpStatus = {
  state: "connected", tools: ["fixture"], error: null, checked_at: null, missing_secrets: [], sign_in: null,
};
const cappedInventory: McpListResult = {
  ...inventory("local"),
  servers: [{
    name: "capped",
    config: {
      command: "fixture-server", args: [], env: {}, secret_env: {}, url: null, headers: {},
      bearer_secret: null, allow: [], enabled: true, timeout_s: null, catalog: null, limits: { memory_mb: 128 },
    },
    status: { ...connected, state: "error", error: "failed: memory limit", tools: [] },
  }],
};

test("a successful manual MCP test leaves the Installed runtime cap failure in view", async () => {
  const requests = inventoryRequests();
  const reports: McpStatus[] = [];
  const calls: string[] = [];
  const selected: InventoryPeer = {
    async call<Result>(method: string, params?: unknown): Promise<Result> {
      calls.push(method);
      if (method === "mcp.list") return cappedInventory as unknown as Result;
      assert.equal(method, "mcp.test");
      assert.deepEqual(params, { name: "capped" });
      return connected as unknown as Result;
    },
  };
  let shown = cappedInventory;
  await testConnector(selected, "capped", requests.activeSelection(), (status) => reports.push(status),
    () => requests.refresh(
      () => readInventory(selected, null),
      (next) => { shown = next; },
      (failure) => assert.fail(String(failure)),
    ),
  );
  assert.deepEqual(calls, ["mcp.test", "mcp.list"]);
  assert.deepEqual(reports, [connected]);
  assert.equal(shown.servers[0].status.state, "error");
  assert.equal(shown.servers[0].status.error, "failed: memory limit");
});

test("a completed manual MCP test cannot publish or refresh after changing daemon", async () => {
  const requests = inventoryRequests();
  const testResponse = Promise.withResolvers<McpStatus>();
  const oldPeer: InventoryPeer = {
    call<Result>(): Promise<Result> {
      return testResponse.promise as unknown as Promise<Result>;
    },
  };
  const action = testConnector(oldPeer, "capped", requests.activeSelection(), () => assert.fail(), async () => assert.fail());
  requests.retire();
  testResponse.resolve(connected);
  await action;
});

// The Agents row's unread count (src/environments/window/useAgentNotices.ts): marking read is the
// user's call, so inside the app it goes through `runtime_user_call`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { attachDaemon } from "../src/daemon/userCall.ts";
import { readNotices } from "../src/environments/window/useAgentNotices.ts";

const notices = [{ id: 1, environment_id: "env" }, { id: 2, environment_id: "other" }, { id: 3, environment_id: "env" }];

async function open(refused: boolean) {
  const direct: string[] = [];
  const native: unknown[] = [];
  const counts: number[] = [];
  const client = {
    call: async <Result>(method: string): Promise<Result> => {
      direct.push(method);
      // The daemon answers marking read to the user's own process only.
      if (method === "notices.mark_read") throw new Error("forbidden");
      return { notices } as Result;
    },
    daemon: null,
  };
  const scope = globalThis as unknown as { isTauri?: boolean; window?: unknown };
  const before = { isTauri: scope.isTauri, window: scope.window };
  scope.isTauri = true;
  scope.window = {
    __TAURI_INTERNALS__: {
      invoke: async (command: string, args: unknown) => {
        native.push([command, args]);
        if (refused) throw new Error("refused");
        return {};
      },
    },
  };
  attachDaemon({ token: "t" } as never, client);
  try {
    await readNotices(client, "env", true, (count) => counts.push(count));
  } finally {
    attachDaemon(null);
    Object.assign(scope, before);
  }
  return { direct, native, counts };
}

test("opening the section marks its notices read as the user and clears the count", async () => {
  const { direct, native, counts } = await open(false);
  assert.deepEqual(direct, ["notices.list"]);
  assert.deepEqual(native, [["runtime_user_call", { method: "notices.mark_read", params: { ids: [1, 3] }, daemon: "t" }]]);
  assert.deepEqual(counts, [0]);
});

test("a refused mark still shows the unread count", async () => {
  assert.deepEqual((await open(true)).counts, [2]);
});

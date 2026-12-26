import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";

import type { DaemonClient, SessionState } from "@imperium/client";

import type { SessionCtx } from "../src/app/sessions/context.ts";
import { BUDGET_EXCEEDED } from "../src/models/budgets.ts";

// Load the real action and connection modules in Node. Only the platform bridge is stubbed.
const sourceRoot = new URL("../src/", import.meta.url).href;
const userCallUrl = new URL("daemon/userCall.ts", sourceRoot).href;
const browserBridge = "data:text/javascript," + encodeURIComponent(
  'export const isTauri=()=>false; export const invoke=()=>{throw new Error("Unexpected native invocation")};',
);
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (context.parentURL === userCallUrl && specifier === "@tauri-apps/api/core") {
      return { url: browserBridge, shortCircuit: true };
    }
    if (context.parentURL?.startsWith(sourceRoot) && /^\.{1,2}\//.test(specifier) && !specifier.split("/").at(-1)?.includes(".")) {
      return nextResolve(specifier + ".ts", context);
    }
    return nextResolve(specifier, context);
  },
});
const actions = await import("../src/app/sessions/messaging.ts");
const { attachDaemon } = await import("../src/daemon/userCall.ts");
hooks.deregister();

const cases = [
  {
    method: "session.send",
    request: { session_id: "s1", text: "Keep this draft", mode: "queue", typed: true },
    start: (ctx: SessionCtx) => actions.send(ctx)("Keep this draft", "queue"),
  },
  {
    method: "session.builtin",
    request: { session_id: "s1", command: "code_review", args: "main" },
    start: (ctx: SessionCtx) => actions.runBuiltin(ctx)("code_review", "main"),
  },
];

for (const { method, request, start } of cases) {
  test(`a stale ${method} confirmation cannot dispatch to the replacement caller`, { timeout: 3_000 }, async (t) => {
    const calls: { client: string; method: string; params: unknown }[] = [];
    const reports: unknown[] = [];
    const opened = Promise.withResolvers<void>();
    const decision = Promise.withResolvers<boolean>();
    const ask = () => {
      opened.resolve();
      return decision.promise;
    };
    const origin = {
      call: async (rpc: string, params: unknown) => {
        calls.push({ client: "origin", method: rpc, params });
        throw Object.assign(new Error("Limit reached"), {
          code: BUDGET_EXCEEDED,
          data: { budget_id: "budget", action: "ask", message: "Limit reached" },
        });
      },
    };
    const replacement = {
      call: async <T,>(rpc: string, params: unknown): Promise<T> => {
        calls.push({ client: "replacement", method: rpc, params });
        return undefined as T;
      },
    };
    const sessionsRef = { current: { s1: { summary: { reaches_further: true }, busy: false } as SessionState } as SessionCtx["sessions"] };
    const context: Pick<SessionCtx, "client" | "selected" | "sessionsRef" | "setSessions" | "confirm" | "askSendBudget" | "report"> = {
      client: origin as unknown as DaemonClient,
      selected: "s1",
      sessionsRef,
      setSessions: (next) => {
        sessionsRef.current = typeof next === "function" ? next(sessionsRef.current) : next;
      },
      confirm: ask,
      askSendBudget: ask,
      report: (error) => reports.push(error),
    };
    attachDaemon({ url: "ws://origin.invalid", token: "origin" }, origin);
    t.after(() => {
      decision.resolve(false);
      attachDaemon(null);
    });

    const initial = start(context as SessionCtx);
    await opened.promise;
    attachDaemon({ url: "ws://replacement.invalid", token: "replacement" }, replacement);
    decision.resolve(true);

    assert.equal(await initial, false);
    assert.deepEqual(calls, [{ client: "origin", method, params: request }]);
    assert.equal(reports.length, 1);
    assert.match(String(reports[0]), /connection changed before confirmation/);
  });
}

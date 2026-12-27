// The user-only daemon calls (daemon/userCall.ts): inside the app they go through the native
// `runtime_user_call` command with the method, the params and the daemon the window is attached
// to; outside it they are ordinary calls.

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

import { NEEDS_DESKTOP, NOT_CONNECTED, attachToSession, callAsUser, callGated, makeUserCaller, refusedOutsideApp, turnCallerFor, userCaller, wideningCaller, withAttachedDaemon } from "../src/daemon/userCall.ts";

test("inside the app a settings call goes through the native command, not the daemon connection", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const direct: string[] = [];
  const result = await callAsUser<{ ok: boolean }>(
    {
      call: async (method) => {
        direct.push(method);
        return { ok: false } as never;
      },
    },
    "config.set",
    { key: "runtime.llamacpp.custom_path", value: "/opt/llama-server" },
    {
      inside: true,
      invoke: async (command, args) => {
        sent.push([command, args]);
        return { ok: true };
      },
    },
    "launch-token",
  );
  assert.deepEqual(sent, [["runtime_user_call", { method: "config.set", params: { key: "runtime.llamacpp.custom_path", value: "/opt/llama-server" }, daemon: "launch-token" }]]);
  assert.deepEqual(direct, []);
  assert.equal(result.ok, true);
});

test("outside the app it is an ordinary daemon call", async () => {
  const direct: Array<[string, unknown]> = [];
  const result = await callAsUser<{ ok: boolean }>(
    {
      call: async (method, params) => {
        direct.push([method, params]);
        return { ok: true } as never;
      },
    },
    "runtime.set_server",
    { path: "/opt/llama-server" },
    {
      inside: false,
      invoke: async () => {
        throw new Error("no native command outside the app");
      },
    },
  );
  assert.deepEqual(direct, [["runtime.set_server", { path: "/opt/llama-server" }]]);
  assert.equal(result.ok, true);
});

test("a refusal from the daemon reaches the caller as an error", async () => {
  await assert.rejects(
    callAsUser(
      { call: async () => ({}) as never },
      "config.set",
      { key: "mcp.trusted_projects", value: null },
      {
        inside: true,
        invoke: async () => {
          throw "only a process of your own on the local socket may make the change";
        },
      },
      "launch-token",
    ),
  );
});

test("inside the app a window that is not attached to a daemon sends nothing", async () => {
  let sent = 0;
  await assert.rejects(
    callAsUser(
      { call: async () => ({}) as never },
      "approvals.respond",
      { id: 1, approve: true },
      {
        inside: true,
        invoke: async () => {
          sent += 1;
          return {};
        },
      },
      null,
    ),
    /not connected/,
  );
  assert.equal(sent, 0);
});

test("the user's own message in a project agent's session goes on the app's own connection and succeeds", async () => {
  // A project agent's own session: not persistent, not started by an agent, in no environment
  // with rules of its own. Only the daemon's `reaches_further` says it reaches further.
  const projectAgent = {
    session_id: "s-agent",
    persistent: false,
    environment_id: null,
    reaches_further: true,
  };
  const plain = { ...projectAgent, session_id: "s-plain", reaches_further: false };
  const own: string[] = [];
  const webview: string[] = [];
  const ownCaller = {
    call: async <Result,>(method: string) => {
      own.push(method);
      return { queued: false } as Result;
    },
  };
  // The webview's connection is a token holder the daemon refuses here, as it would (-32005).
  const webviewCaller = {
    call: async <Result,>(method: string): Promise<Result> => {
      webview.push(method);
      throw Object.assign(new Error("only a process of your own may send a message to this session"), { code: -32005 });
    },
  };
  const sent = await turnCallerFor(projectAgent, ownCaller, webviewCaller).call<{ queued: boolean }>("session.send", {
    session_id: "s-agent",
    text: "hello",
  });
  assert.equal(sent.queued, false);
  assert.deepEqual(own, ["session.send"]);
  assert.deepEqual(webview, []);
  // A plain session stays on the webview's connection; no summary yet, too.
  assert.equal(turnCallerFor(plain, ownCaller, webviewCaller), webviewCaller);
  assert.equal(turnCallerFor(undefined, ownCaller, webviewCaller), webviewCaller);
});

test("the app's other own commands name the daemon the window is attached to, or none", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const native = async (command: string, args: Record<string, unknown>) => {
    sent.push([command, args]);
    return { erased: true };
  };
  await withAttachedDaemon(native, () => "launch-token")("session_erase", { session: "s1" });
  // With no daemon attached the command gets an empty token, which the app refuses.
  await withAttachedDaemon(native, () => null)("browser_control", { session: "s1", user: true });
  assert.deepEqual(sent, [
    ["session_erase", { session: "s1", daemon: "launch-token" }],
    ["browser_control", { session: "s1", user: true, daemon: "" }],
  ]);
});

/** A webview connection and an app bridge that record which of them took each call. */
function routes(refusal?: string) {
  const webview: string[] = [];
  const own: string[] = [];
  return {
    webview,
    own,
    client: {
      call: async <Result,>(method: string) => {
        webview.push(method);
        return {} as Result;
      },
    },
    bridge: {
      inside: true,
      invoke: async (_command: string, args: Record<string, unknown>) => {
        own.push(String(args.method));
        if (refusal) throw refusal;
        return {};
      },
    },
  };
}

test("a plain path is attached on the app's own connection; mentions and uploads are not", async () => {
  const { webview, own, client, bridge } = routes();
  await attachToSession(client, { session_id: "s", name: "a.txt", path: "/downloads/a.txt" }, bridge, "launch-token");
  assert.deepEqual([own, webview], [["session.attach"], []]);
  await attachToSession(client, { session_id: "s", name: "a.txt", path: "a.txt", mention: true }, bridge, "launch-token");
  await attachToSession(client, { session_id: "s", name: "a.png", data: "AA==" }, bridge, "launch-token");
  assert.deepEqual([own, webview], [["session.attach"], ["session.attach", "session.attach"]]);
});

test("a gated call for another daemon goes to that daemon; its other refusals stay errors", async () => {
  const elsewhere = routes("this window is attached to another imperium-core than the one on this computer's local socket");
  await callGated(elsewhere.client, "models.unload", { model: "m" }, elsewhere.bridge, "remote-token");
  assert.deepEqual([elsewhere.own, elsewhere.webview], [["models.unload"], ["models.unload"]]);
  const refused = routes("imperium-core returned error -32005: refused");
  await assert.rejects(async () => callGated(refused.client, "models.unload", { model: "m" }, refused.bridge, "launch-token"));
  assert.deepEqual(refused.webview, []);
});

test("outside the app the user's caller makes the call on the window's own client", async () => {
  const direct: Array<[string, unknown]> = [];
  const caller = makeUserCaller(
    () => ({ inside: false, invoke: async () => assert.fail("no native bridge outside the app") }),
    () => "launch-token",
    () => ({
      call: async <Result,>(method: string, params?: unknown) => {
        direct.push([method, params]);
        return { saved: true } as Result;
      },
    }),
  );
  const result = await caller.call<{ saved: boolean }>("budgets.set", { limits: [] });
  assert.deepEqual(direct, [["budgets.set", { limits: [] }]]);
  assert.equal(result.saved, true);
});

test("outside the app a call the daemon keeps for the desktop app says to open the app, not a raw error", async () => {
  const refuse = (error: Error) =>
    makeUserCaller(
      () => ({ inside: false, invoke: async () => assert.fail("no native bridge outside the app") }),
      () => "launch-token",
      () => ({ call: async () => Promise.reject(error) }),
    );
  const forbidden = Object.assign(new Error("only a process of your own on the local socket may change the budgets"), { code: -32005 });
  const userOnly = Object.assign(new Error("this changes what the daemon launches"), { code: -32013 });
  for (const error of [forbidden, userOnly]) {
    await assert.rejects(refuse(error).call("config.set", {}), (thrown: Error) => {
      assert.equal(thrown.message, NEEDS_DESKTOP);
      assert.doesNotMatch(thrown.message, /invoke|-320/);
      return true;
    });
  }
  // Any other failure reaches the caller unchanged.
  const other = Object.assign(new Error("budget limit must be positive"), { code: -32602 });
  await assert.rejects(refuse(other).call("budgets.set", {}), /budget limit must be positive/);
  assert.equal(refusedOutsideApp(other), false);
});

test("outside the app with no daemon attached the user's caller says so and sends nothing", async () => {
  const caller = makeUserCaller(
    () => ({ inside: false, invoke: async () => assert.fail("no native bridge outside the app") }),
    () => null,
    () => null,
  );
  await assert.rejects(caller.call("session.respond", {}), (thrown: Error) => thrown.message === NOT_CONNECTED);
});

test("inside the app the user's caller still goes through the native command", async () => {
  const sent: string[] = [];
  const caller = makeUserCaller(
    () => ({
      inside: true,
      invoke: async (command, args) => {
        sent.push(`${command}:${String(args.method)}:${String(args.daemon)}`);
        return { ok: true };
      },
    }),
    () => "launch-token",
    () => ({ call: async () => assert.fail("the webview's client is not used inside the app") }),
  );
  await caller.call("session.respond", { decision: "allow" });
  assert.deepEqual(sent, ["runtime_user_call:session.respond:launch-token"]);
});

test("a widening call goes on the window's own connection only when that daemon is a server", () => {
  const connected = (server: boolean) => ({ call: async () => ({}) as never, daemon: { server } as never });
  const server = connected(true);
  assert.equal(wideningCaller(server), server);
  assert.equal(wideningCaller(connected(false)), userCaller);
  assert.equal(wideningCaller({ call: server.call } as never), userCaller);
});

test("every user-only method the app sends is one the native command makes", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const list = (text: string, from: string) => [...text.slice(text.indexOf(from), text.indexOf("\n];", text.indexOf(from))).matchAll(/"([a-z_]+\.[a-z_]+)"/g)].map((m) => m[1]);
  const userOnly = [...list(read("../../../crates/imperium-core/src/rpc/access.rs"), "USER_ONLY_METHODS"), "phone.devices"];
  const made = new Set(list(read("../src-tauri/src/runtime_call.rs"), "const METHODS"));
  const sent = readdirSync(new URL("../src/", import.meta.url), { recursive: true })
    .map(String)
    .filter((file) => /\.tsx?$/.test(file))
    .map((file) => read(`../src/${file.replaceAll("\\", "/")}`))
    .join("\n");
  // The editor's `lang.*` calls go through `lang_request`, which keeps its own list.
  const missing = userOnly.filter((name) => !name.startsWith("lang.") && sent.includes(`"${name}"`) && !made.has(name));
  assert.deepEqual(missing, []);
});

const source = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");

test("no user-only method is sent on the webview's plain connection", () => {
  const rust = readFileSync(new URL("../../../crates/imperium-core/src/rpc/access.rs", import.meta.url), "utf8");
  const from = rust.indexOf("USER_ONLY_METHODS: &[&str]");
  const userOnly = [...rust.slice(from, rust.indexOf("\n];", from)).matchAll(/"([a-z_]+\.[a-z_]+)"/g)].map((m) => m[1]);
  assert.ok(userOnly.includes("remote.status"));
  const files = readdirSync(new URL("../src/", import.meta.url), { recursive: true }).map(String).filter((file) => /\.tsx?$/.test(file));
  const plain = files.flatMap((file) => {
    const text = source(file.replaceAll("\\", "/"));
    return [...userOnly, "phone.devices"]
      .filter((name) => !name.startsWith("lang."))
      .filter((name) => new RegExp(`\\bclient\\s*\\??\\.call(<[^()]*>)?\\(\\s*"${name.replace(".", "\\.")}"`).test(text))
      // The player's fallback for a host without the app; useSpeech.ts gives it `callGated`.
      .filter((name) => !(file.endsWith("player.ts") && name === "voice.consent_grant"))
      .map((name) => `${file}: ${name}`);
  });
  assert.deepEqual(plain, []);
});

// The daemon takes these, in a permission mode that asks nobody, only from the app's own connection.
test("a new session's first message and a run's resume go on the app's own connection", () => {
  assert.match(source("app/sessions/lifecycle.ts"), /sendWithBudget\(ctx, client, first, wideningCaller\(client\)\)/);
  assert.match(source("workflows/WorkflowTree.tsx"), /callGated\(client, "workflows\.run"/);
});

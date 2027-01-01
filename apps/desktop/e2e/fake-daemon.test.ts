// The fake daemon's own checks: it must behave like the daemon where the app depends on it, or
// the browser checks prove nothing.

import assert from "node:assert/strict";
import { test } from "node:test";

import { FakeDaemon, HANDSHAKE_REQUIRED, INTERNAL_ERROR, METHOD_NOT_FOUND, PROTOCOL, RpcFailure } from "./fake-daemon.ts";

function open(url: string, protocols: string[]): Promise<WebSocket> {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url, protocols);
    socket.addEventListener("open", () => resolve(socket), { once: true });
    socket.addEventListener("error", () => reject(new Error("refused")), { once: true });
  });
}

function ask(socket: WebSocket, id: number, method: string, params: unknown = {}): Promise<Record<string, unknown>> {
  return new Promise((resolve) => {
    socket.addEventListener("message", (event) => resolve(JSON.parse(String(event.data)) as Record<string, unknown>), { once: true });
    socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
  });
}

const HELLO = { client: { name: "t", version: "0" }, protocol: PROTOCOL };

test("it answers the handshake and then refuses an unknown method", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const socket = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    const hello = await ask(socket, 1, "system.handshake", HELLO);
    assert.equal(hello.id, 1);
    assert.equal((hello.result as { daemon: { name: string } }).daemon.name, "imperium-core");
    const unknown = await ask(socket, 2, "no.such_method");
    assert.equal((unknown.error as { code: number }).code, METHOD_NOT_FOUND);
    socket.close();
  } finally {
    await daemon.stop();
  }
});

test("any method before the handshake is refused, on its own connection", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const first = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    const early = await ask(first, 1, "session.list");
    assert.equal((early.error as { code: number }).code, HANDSHAKE_REQUIRED);
    await ask(first, 2, "system.handshake", HELLO);
    assert.ok("result" in (await ask(first, 3, "session.list")));
    // Another connection has not shaken hands, whatever the first did.
    const second = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    assert.equal(((await ask(second, 1, "session.list")).error as { code: number }).code, HANDSHAKE_REQUIRED);
    first.close();
    second.close();
  } finally {
    await daemon.stop();
  }
});

test("a connection with the wrong token, or none, is refused with 401 before it opens", async () => {
  const daemon = new FakeDaemon();
  const { url } = await daemon.start();
  try {
    await assert.rejects(open(url, ["imperium.v0", "imperium.token.wrong"]));
    await assert.rejects(open(url, ["imperium.v0"]));
    const status = await new Promise<number>((resolve, reject) => {
      import("node:http")
        .then(({ request }) => {
          const upgrade = request(url.replace("ws:", "http:"), {
            headers: { Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": "AAAAAAAAAAAAAAAAAAAAAA==", "Sec-WebSocket-Protocol": "imperium.v0" },
          });
          upgrade.on("response", (response) => resolve(response.statusCode ?? 0));
          upgrade.on("error", reject);
          upgrade.end();
        })
        .catch(reject);
    });
    assert.equal(status, 401);
  } finally {
    await daemon.stop();
  }
});

test("a scripted method answers, a failure keeps its code and data, and any other throw is internal", async () => {
  const daemon = new FakeDaemon();
  daemon.on("files.read", () => ({ text: "hello" }));
  daemon.on("files.refused", () => {
    throw new RpcFailure(-32005, "not for this client", { why: "phone" });
  });
  daemon.on("files.broken", () => {
    throw new Error("boom");
  });
  assert.deepEqual(await daemon.dispatch("files.read", {}), { result: { text: "hello" } });
  assert.deepEqual(await daemon.dispatch("files.refused", {}), { error: { code: -32005, message: "not for this client", data: { why: "phone" } } });
  assert.deepEqual(await daemon.dispatch("files.broken", {}), { error: { code: INTERNAL_ERROR, message: "boom" } });
  const missing = await daemon.dispatch("files.nothing", {});
  assert.ok("error" in missing && missing.error.code === METHOD_NOT_FOUND);
  assert.equal(daemon.calls.length, 4);
});

test("the protocol version it reports was read from the crate", () => {
  assert.ok(Number.isInteger(PROTOCOL.major) && Number.isInteger(PROTOCOL.minor), JSON.stringify(PROTOCOL));
});

/** Collects the notifications a socket receives, by method. */
function notices(socket: WebSocket): { method: string; params: Record<string, unknown> }[] {
  const seen: { method: string; params: Record<string, unknown> }[] = [];
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(String(event.data)) as { id?: number; method?: string; params?: Record<string, unknown> };
    if (message.id === undefined && message.method) seen.push({ method: message.method, params: message.params ?? {} });
  });
  return seen;
}

/** `ask`, for a socket that also receives notifications: waits for the answer with the request's id. */
function call(socket: WebSocket, id: number, method: string, params: unknown = {}): Promise<Record<string, unknown>> {
  return new Promise((resolve) => {
    const onMessage = (event: MessageEvent): void => {
      const message = JSON.parse(String(event.data)) as Record<string, unknown>;
      if (message.id !== id) return;
      socket.removeEventListener("message", onMessage);
      resolve(message);
    };
    socket.addEventListener("message", onMessage);
    socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
  });
}

test("a failing call answers an error, and the daemon can go away and come back", async () => {
  const daemon = new FakeDaemon();
  daemon.fail("session.send", "the model is unreachable");
  assert.deepEqual(await daemon.dispatch("session.send", {}), { error: { code: INTERNAL_ERROR, message: "the model is unreachable" } });
  assert.deepEqual(daemon.called("session.send"), [{}]);

  const { url, token } = await daemon.start();
  try {
    const protocols = ["imperium.v0", `imperium.token.${token}`];
    const socket = await open(url, protocols);
    const closed = new Promise<void>((resolve) => socket.addEventListener("close", () => resolve(), { once: true }));
    daemon.drop();
    await closed;
    await assert.rejects(open(url, protocols));
    daemon.resume();
    (await open(url, protocols)).close();
  } finally {
    await daemon.stop();
  }
});

test("a live session runs a turn, queues what is sent meanwhile, steers, and answers a permission request", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const socket = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    await call(socket, 1, "system.handshake", HELLO);
    const seen = notices(socket);
    const events = () => seen.filter((notice) => notice.method === "session.event").map((notice) => (notice.params.event as { type: string }).type);
    const live = daemon.live("s1");

    // Idle: a message starts a turn. Busy: the next ones wait in the queue.
    await call(socket, 2, "session.send", { session_id: "s1", text: "first" });
    assert.equal(live.busy, true);
    await call(socket, 3, "session.send", { session_id: "s1", text: "second" });
    await call(socket, 4, "session.send", { session_id: "s1", text: "third" });
    assert.deepEqual(live.queue.map((message) => [message.id, message.text]), [["q1", "second"], ["q2", "third"]]);

    await call(socket, 5, "session.queue", { session_id: "s1", action: "edit", id: "q1", text: "second, edited" });
    await call(socket, 6, "session.queue", { session_id: "s1", action: "steer", id: "q1" });
    live.deliverSteering();
    await call(socket, 7, "session.queue", { session_id: "s1", action: "remove", id: "q2" });
    assert.deepEqual(live.queue, []);
    const steered = seen.find((notice) => (notice.params.event as { type?: string } | undefined)?.type === "steered");
    assert.equal((steered?.params.event as { text: string }).text, "second, edited");

    // A permission request holds its tool call until it is answered; a denial fails the call.
    live.ask(7, "run_command", "rm -rf target");
    await call(socket, 8, "session.respond", { session_id: "s1", request_id: 7, decision: "deny" });
    assert.equal(live.decisions.get(7), "deny");
    const finished = seen.findLast((notice) => (notice.params.event as { type?: string } | undefined)?.type === "tool_finished");
    assert.equal((finished?.params.event as { ok: boolean }).ok, false);

    live.end();
    await call(socket, 9, "session.list");
    assert.equal(live.busy, false);
    assert.deepEqual(events().slice(0, 2), ["turn_started", "status_changed"]);
    assert.deepEqual(events().slice(-2), ["turn_completed", "status_changed"]);
    // Another session's messages are not this one's.
    await call(socket, 10, "session.send", { session_id: "other", text: "elsewhere" });
    assert.equal(live.busy, false);
    socket.close();
  } finally {
    await daemon.stop();
  }
});

test("a session made or changed through the daemon is listed and announced", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const socket = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    await call(socket, 1, "system.handshake", HELLO);
    const seen = notices(socket);
    const created = await call(socket, 2, "session.create", { environment_id: "env-demo", model: "cloud:sage" });
    assert.equal((created.result as { session_id: string }).session_id, "s2");
    await call(socket, 3, "session.control", { session_id: "s2", action: "archive" });
    const listed = await call(socket, 4, "session.list");
    const sessions = (listed.result as { sessions: { session_id: string; archived: boolean; model: string }[] }).sessions;
    assert.deepEqual(sessions.map((session) => [session.session_id, session.archived]), [["s1", false], ["s2", true]]);
    assert.deepEqual(seen.map((notice) => notice.method), ["session.created", "session.updated"]);
    socket.close();
  } finally {
    await daemon.stop();
  }
});

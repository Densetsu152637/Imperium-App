import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";

import { attachDaemon, type Bridge } from "../src/daemon/userCall.ts";
import { createPairing, onThisComputer, qrPath, requestPairLink, type PairLink, type PairingView } from "../src/settings/phoneLink.ts";

const test = process.env.IMPERIUM_PHONE_TESTS === "true" ? nodeTest : nodeTest.skip;
const code = (link: string): PairLink => ({ link, expires_in_s: 120, modules: [[true]] });

/** A panel whose requests the test counts; each answers with the next numbered link. */
function panel(answer: (number: number) => Promise<PairLink> = async (number) => code(`link-${number}`)) {
  const asked: string[][] = [];
  const views: PairingView[] = [];
  const pairing = createPairing(
    (scopes) => {
      asked.push(scopes);
      return answer(asked.length);
    },
    (view) => views.push(view),
  );
  return { pairing, asked, now: () => views[views.length - 1]! };
}

test("the box is off when the panel opens and asks for no scopes, and ticked for read, approve and resume", async () => {
  const { pairing, asked, now } = panel();
  await pairing.open();
  assert.equal(now().resume, false);
  await pairing.setResume(true);
  assert.deepEqual(asked, [[], ["read", "approve", "resume"]]);
  pairing.close();
  await pairing.open();
  assert.equal(now().resume, false);
  assert.deepEqual(asked[2], []);
  pairing.close();
});

test("changing the box removes the code and asks again, and a code goes when it expires or the panel closes", async (context) => {
  context.mock.timers.enable({ apis: ["setTimeout"] });
  const { pairing, now } = panel();
  await pairing.open();
  assert.equal(now().code?.link, "link-1");

  const changed = pairing.setResume(true);
  assert.equal(now().code, null);
  await changed;
  assert.equal(now().code?.link, "link-2");

  context.mock.timers.tick(119_999);
  assert.equal(now().code?.link, "link-2");
  context.mock.timers.tick(1);
  assert.equal(now().code, null);
  assert.equal(now().expired, true);

  await pairing.renew();
  assert.equal(now().code?.link, "link-3");
  pairing.close();
  assert.equal(now().code, null);
  assert.equal(now().open, false);
  context.mock.timers.tick(120_000);
  assert.equal(now().expired, false);
});

test("requests go one at a time, and an answer or a request no longer wanted is dropped", async () => {
  const waiting: Array<(link: PairLink) => void> = [];
  const { pairing, asked, now } = panel(() => new Promise((resolve) => waiting.push(resolve)));
  void pairing.open();
  await Promise.resolve();
  void pairing.setResume(true);
  const last = pairing.setResume(false);
  await Promise.resolve();
  assert.equal(asked.length, 1);
  waiting[0]!(code("stale"));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(now().code, null);
  assert.deepEqual(asked, [[], []]);
  waiting[1]!(code("current"));
  await last;
  assert.equal(now().code?.link, "current");
  pairing.close();
});

test("a refusal is shown in place of a code", async () => {
  const { pairing, now } = panel(async () => {
    throw "The phone listener is off: set phone.bind, restart Imperium Core, then try again.";
  });
  await pairing.open();
  assert.equal(now().code, null);
  assert.equal(now().busy, false);
  assert.match(now().error ?? "", /phone\.bind/);
});

test("the link is asked of the app's own command, naming the attached daemon", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const bridge: Bridge = {
    inside: true,
    invoke: async (command, args) => {
      sent.push([command, args]);
      return code("link");
    },
  };
  attachDaemon({ url: "ws://127.0.0.1:1/rpc", token: "this-daemon" });
  try {
    await requestPairLink(["read", "approve", "resume"], bridge);
  } finally {
    attachDaemon(null);
  }
  assert.deepEqual(sent, [["phone_pair_link", { scopes: ["read", "approve", "resume"], daemon: "this-daemon" }]]);
});

test("the panel is offered only when attached to this computer's daemon", async () => {
  const bridge = (inside: boolean): Bridge => ({ inside, invoke: async () => ({ token: "local" }) });
  assert.equal(await onThisComputer(bridge(true), "local", false), true);
  assert.equal(await onThisComputer(bridge(true), "other", false), false);
  assert.equal(await onThisComputer(bridge(true), "local", true), false);
  assert.equal(await onThisComputer(bridge(true), null, false), false);
  assert.equal(await onThisComputer(bridge(false), "local", false), false);
  const stopped: Bridge = { inside: true, invoke: () => Promise.reject(new Error("not running")) };
  assert.equal(await onThisComputer(stopped, "local", false), false);
});

test("the dark modules are drawn inside a light border of four", () => {
  assert.deepEqual(
    qrPath([
      [true, false],
      [false, true],
    ]),
    { side: 10, path: "M4 4h1v1h-1zM5 5h1v1h-1z" },
  );
});

// Settings → Machine pool (docs/journeys/settings/SET-16-machine-pool.md), against a scripted
// daemon: pair, pair back, pause, revoke one direction; and a daemon without the pool.

import type { Locator, Page } from "@playwright/test";
import type { PoolPeer, PoolWorkerMode } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { RpcFailure, type FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";
import { reduceTransparency, restoreTransparency } from "./transparency.ts";

test.use({ viewport: { width: 1440, height: 900 } });

const OTHER: PoolPeer = { id: "fp-other", name: "Tower", serves: false, uses: false, connected: true, paired_at: "2026-01-01T00:00:00Z" };

function pool(daemon: FakeDaemon) {
  let peers: PoolPeer[] = [];
  let open = false;
  let mode: PoolWorkerMode = { enabled: false, addresses: [], paused: false, on_battery: false };
  daemon.on("pool.peers", () => ({ peers, pairing_open: open, self_id: "fp-own", self_name: "Laptop" }));
  daemon.on("pool.status", () => ({ workers: peers.filter((peer) => peer.uses).map((peer) => ({ id: peer.id, name: peer.name, state: "lost" })) }));
  daemon.on("pool.worker.status", () => mode);
  daemon.on("pool.pair_begin", () => {
    open = true;
    return { code: "CODE-1234", expires_in_s: 300, addresses: ["192.0.2.1:4000"] };
  });
  daemon.on("pool.pair_accept", () => {
    peers = [{ ...OTHER, serves: peers[0]?.serves ?? false, uses: true }];
    return { peer: peers[0] };
  });
  daemon.on("pool.worker.enable", (params) => {
    const { enabled, on_battery } = params as { enabled: boolean; on_battery: boolean };
    mode = { ...mode, enabled, on_battery, unavailable: enabled ? "power_unknown" : undefined };
    return mode;
  });
  daemon.on("pool.worker.pause", (params) => (mode = { ...mode, paused: (params as { paused: boolean }).paused }));
  daemon.on("pool.revoke", (params) => {
    const { right } = params as { right: "serves" | "uses" };
    peers = peers.map((peer) => ({ ...peer, [right]: false }));
    return { found: true, peer_told: true };
  });
  return {
    /** The other computer used the code. */
    useCode: () => {
      peers = [{ ...OTHER, serves: true }];
      open = false;
    },
  };
}

/** Shows another page of the open Settings window: the list is on Devices, pairing on Self-hosting. */
async function show(settings: Locator, section: "Devices" | "Self-hosting") {
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: section, exact: true }).click();
}

async function openPool(page: Page): Promise<Locator> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Devices" }).click();
  return settings;
}

test("pair, pair back, pause and revoke one direction", async ({ page, daemon }) => {
  const other = pool(daemon);
  const settings = await openPool(page);
  await expect(settings.getByText("No paired computers.")).toBeVisible();

  await settings.getByRole("button", { name: "Pair under Self-hosting" }).click();
  await settings.getByRole("button", { name: "Show pairing code" }).click();
  await expect(settings.getByRole("group", { name: "Pairing code" })).toContainText("fp-own");
  other.useCode();
  const paired = settings.getByRole("status", { name: "Paired" });
  await expect(paired).toContainText("fp-own");
  await expect(paired).toContainText("fp-other");

  await settings.getByRole("textbox", { name: "Pairing code from the other computer" }).fill("CODE-5678");
  await settings.getByRole("button", { name: "Pair", exact: true }).click();
  await expect(settings.getByRole("textbox", { name: "Pairing code from the other computer" })).toHaveValue("");
  await show(settings, "Devices");
  const tower = settings.getByRole("listitem", { name: "Tower" });
  await expect(tower).toContainText("Unreachable");

  await show(settings, "Self-hosting");
  // The switch shows the daemon's answer, not the click, so `check()` (which wants it on at once) does not fit.
  const workerMode = settings.getByRole("switch", { name: "Worker mode" });
  await expect(workerMode).not.toBeChecked();
  await workerMode.click();
  await expect(workerMode).toBeChecked();
  expect(daemon.called("pool.worker.enable")).toEqual([{ enabled: true, on_battery: false }]);
  await expect(page.getByText("Worker mode on")).toBeVisible();
  await expect(settings.getByText(/Also on battery” to offer it anyway/)).toBeVisible();
  await settings.getByRole("checkbox", { name: "Also on battery" }).check();
  await settings.getByRole("button", { name: "Pause" }).click();
  await expect(page.getByText("Worker mode paused")).toBeVisible();

  await show(settings, "Devices");
  await tower.getByRole("button", { name: "Stop taking work from it" }).click();
  await page.getByRole("button", { name: "Stop taking work", exact: true }).click();
  await expect(tower.getByRole("button", { name: "Stop taking work from it" })).toHaveCount(0);
  await expect(tower.getByRole("button", { name: "Stop sending work to it" })).toBeVisible();
  await expectAccessible(page, "the machine pool");
});

test("a daemon without the pool gets the reason and no controls", async ({ page }) => {
  const settings = await openPool(page);
  await expect(settings.getByText(/machine pool is not available here/)).toBeVisible();
  await expect(settings.getByRole("button", { name: "Show pairing code" })).toHaveCount(0);
  await expect(settings.getByRole("switch", { name: "Worker mode" })).toHaveCount(0);
});

const RELAY = "Reach paired computers through the relay";

/** A scripted relay switch, as a daemon built with it answers. */
function relay(daemon: FakeDaemon, start: { on?: boolean; capped?: boolean } = {}) {
  let state = { on: false, remote_access: false, capped: false, ...start };
  daemon.on("pool.relay.status", () => state);
  daemon.on("pool.relay.set", (params) => (state = { ...state, on: (params as { on: boolean }).on }));
}

test("the relay switch is off, says what the relay keeps, and is turned on only by the user", async ({ page, daemon }) => {
  pool(daemon);
  relay(daemon);
  const settings = await openPool(page);
  const toggle = settings.getByRole("switch", { name: RELAY });
  const status = settings.getByRole("status", { name: "Relay" });
  await expect(toggle).not.toBeChecked();
  await expect(toggle).toHaveAccessibleDescription(/metadata linked to your account/);
  await expect(settings.getByText(/metadata linked to your account: which computers connect/)).toBeVisible();
  await expect(status).toContainText("The relay is off.");
  expect(daemon.called("pool.relay.set")).toEqual([]);

  // By keyboard; the switch keeps the focus and the change is said in a status region.
  await toggle.focus();
  await page.keyboard.press("Space");
  await expect(toggle).toBeChecked();
  await expect(toggle).toBeFocused();
  await expect(status).toContainText("The relay is on.");
  await expect(status).toContainText("turn on Away from home");
  expect(daemon.called("pool.relay.set")).toEqual([{ on: true }]);
  await expectAccessible(page, "the machine pool relay switch");
});

test("a capped relay says so, and a worker reached through the relay is marked", async ({ page, daemon }) => {
  pool(daemon);
  relay(daemon, { on: true, capped: true });
  daemon.on("pool.peers", () => ({ peers: [{ ...OTHER, uses: true }, { ...OTHER, id: "fp-desk", name: "Desk", uses: true }], pairing_open: false }));
  daemon.on("pool.status", () => ({
    workers: [
      { id: "fp-other", name: "Tower", state: "connected", path: "relay" },
      { id: "fp-desk", name: "Desk", state: "connected", path: "lan" },
    ],
  }));
  const settings = await openPool(page);
  await expect(settings.getByRole("status", { name: "Relay" })).toContainText("This month's relay limit is used up. Your local network still works.");
  await expect(settings.getByRole("listitem", { name: "Tower" })).toContainText("Through the relay");
  await expect(settings.getByRole("listitem", { name: "Desk" })).toContainText("Connected.");
  await expect(settings.getByRole("listitem", { name: "Desk" })).not.toContainText("Through the relay");
  expect(daemon.called("pool.relay.set")).toEqual([]);
});

test("a build without the relay has no relay row, and the rest of the section works", async ({ page, daemon }) => {
  pool(daemon);
  daemon.on("pool.relay.status", () => {
    throw new RpcFailure(-32601, "pool.relay.status is not available in this build");
  });
  const settings = await openPool(page);
  await expect(settings.getByText("No paired computers.")).toBeVisible();
  await expect.poll(() => daemon.called("pool.relay.status").length).toBeGreaterThan(0);
  await expect(settings.getByRole("switch", { name: RELAY })).toHaveCount(0);
  await expect(settings.getByRole("status", { name: "Relay" })).toHaveCount(0);
  await expect(settings.getByText(RELAY)).toHaveCount(0);
  await expect(settings.getByText(/Could not read the relay switch/)).toHaveCount(0);
  await settings.getByRole("button", { name: "Pair under Self-hosting" }).click();
  await expect(settings.getByRole("switch", { name: "Worker mode" })).toBeVisible();
  await settings.getByRole("button", { name: "Show pairing code" }).click();
  await expect(settings.getByRole("group", { name: "Pairing code" })).toContainText("CODE-1234");
});

// docs/journeys/settings/SET-16-machine-pool.md: a read-only subagent sent to a worker.
test("send a read-only subagent to a worker and approve its request", async ({ page, daemon }, info) => {
  let waiting = [{ id: "pv1", worker: "Tower", sent: ["src/main.rs"], left_out: [{ path: ".env", reason: "secret" }], bytes: 2048, grantable: ["API_TOKEN"] }];
  daemon.on("pool.status", () => ({ workers: [{ id: "fp-other", name: "Tower", state: "connected" }] }));
  daemon.on("pool.dispatch_preview", () => ({ previews: waiting }));
  daemon.on("pool.dispatch_decide", () => {
    waiting = [];
    return { accepted: true };
  });
  const live = daemon.live("s1");
  await openApp(page);
  const session = panel(page, "Session");
  await messageBox(page).fill("Read the code on Tower");
  await session.getByRole("button", { name: "Send" }).click();

  const preview = session.getByRole("region", { name: "Send to a pool worker" });
  await expect(preview).toContainText("Send to Tower? 1 files, 2 KB.");
  await expect(preview.getByRole("checkbox", { name: "API_TOKEN" })).not.toBeChecked();
  for (const [name, scheme, reduced] of [["dark", "dark", false], ["light", "light", false], ["reduced-transparency", "dark", true]] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    if (reduced) await reduceTransparency(page);
    else await restoreTransparency(page);
    await info.attach(`pool-preview-${name}`, { body: await page.screenshot(), contentType: "image/png" });
  }
  await preview.getByRole("button", { name: "Send", exact: true }).click();
  await expect(preview).toHaveCount(0);
  expect(daemon.called("pool.dispatch_decide")).toHaveLength(1);

  live.event({ type: "permission_requested", request_id: 7, tool: "run_command", summary: "Run cargo check", worker: "Tower" });
  await expect(session.getByText("on Tower", { exact: true })).toBeVisible();
  await session.getByRole("button", { name: /^Allow/ }).first().click();
  await expect.poll(() => daemon.called("session.respond")).toHaveLength(1);
});

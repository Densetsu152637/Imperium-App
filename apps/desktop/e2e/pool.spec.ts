// Settings → Machine pool (docs/journeys/settings/SET-16-machine-pool.md), against a scripted
// daemon: pair, pair back, pause, revoke one direction; and a daemon without the pool.

import type { Locator, Page } from "@playwright/test";
import type { PoolPeer, PoolWorkerMode } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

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

async function openPool(page: Page): Promise<Locator> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Machine pool" }).click();
  return settings;
}

test("pair, pair back, pause and revoke one direction", async ({ page, daemon }) => {
  const other = pool(daemon);
  const settings = await openPool(page);
  await expect(settings.getByText("No paired computers.")).toBeVisible();

  await settings.getByRole("button", { name: "Show pairing code" }).click();
  await expect(settings.getByRole("group", { name: "Pairing code" })).toContainText("fp-own");
  other.useCode();
  const paired = settings.getByRole("status", { name: "Paired" });
  await expect(paired).toContainText("fp-own");
  await expect(paired).toContainText("fp-other");

  await settings.getByRole("textbox", { name: "Pairing code from the other computer" }).fill("CODE-5678");
  await settings.getByRole("button", { name: "Pair", exact: true }).click();
  const tower = settings.getByRole("listitem", { name: "Tower" });
  await expect(tower).toContainText("Unreachable");

  await settings.getByRole("switch", { name: "Worker mode" }).check();
  await expect(page.getByText("Worker mode on")).toBeVisible();
  await expect(settings.getByText(/Also on battery” to offer it anyway/)).toBeVisible();
  await settings.getByRole("checkbox", { name: "Also on battery" }).check();
  await settings.getByRole("button", { name: "Pause" }).click();
  await expect(page.getByText("Worker mode paused")).toBeVisible();

  await tower.getByRole("button", { name: "Stop taking work from it" }).click();
  await page.getByRole("button", { name: "Stop taking work", exact: true }).click();
  await expect(tower.getByRole("button", { name: "Stop taking work from it" })).toHaveCount(0);
  await expect(tower.getByRole("button", { name: "Stop sending work to it" })).toBeVisible();
  await expectAccessible(page);
});

test("a daemon without the pool gets the reason and no controls", async ({ page }) => {
  const settings = await openPool(page);
  await expect(settings.getByText(/machine pool is not available here/)).toBeVisible();
  await expect(settings.getByRole("button", { name: "Show pairing code" })).toHaveCount(0);
  await expect(settings.getByRole("switch", { name: "Worker mode" })).toHaveCount(0);
});

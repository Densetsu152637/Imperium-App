// Settings → Devices and Self-hosting (REM-02, SET-16): what each page holds, against a scripted
// daemon.

import type { ConfigEntry } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 } });

const phoneTests = process.env.IMPERIUM_PHONE_TESTS === "true";
const RELAY = "relay.example.net";
const AWAY = "Use my devices away from home";

const signedIn = { relay: RELAY, account_email: "pat@example.com", fingerprint: "0a0b0c0d" };

const key = (name: string, label: string, value: unknown): ConfigEntry => ({
  key: name,
  section: "phone",
  label,
  description: `What ${label} does.`,
  kind: typeof value === "boolean" ? "bool" : "string",
  options: [],
  default: typeof value === "boolean" ? false : "",
  value,
  source: "default",
  restart: true,
});

/** The daemon's side of the Devices page: the switch and the paired phones. */
function computer(daemon: FakeDaemon, start: { on?: boolean; relay?: string; account_email?: string; fingerprint?: string }) {
  let status = { on: false, ...start };
  let phones = [
    { id: "p1", name: "First phone", scopes: ["read", "approve"], paired_at: "2026-01-01" },
    { id: "p2", name: "Second phone", scopes: ["read"], paired_at: "2026-01-02" },
  ];
  daemon.on("remote.status", () => status);
  daemon.on("remote.enable", () => (status = { ...status, on: true }));
  daemon.on("phone.devices", () => ({ devices: phones }));
  daemon.on("phone.revoke", (params) => {
    phones = phones.filter((phone) => phone.id !== (params as { id: string }).id);
    return { found: true };
  });
  daemon.on("pool.peers", () => ({
    peers: [{ id: "fp-other", name: "Tower", serves: true, uses: false, connected: true, paired_at: "2026-01-01T00:00:00Z" }],
    pairing_open: false,
    self_id: "fp-own",
    self_name: "Laptop",
  }));
}

async function open(page: import("@playwright/test").Page, section: "Devices" | "Self-hosting") {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: section, exact: true }).click();
  return settings;
}

test("Devices lists this computer, the switch, the phones and the other computers, with no address", async ({ page, daemon }) => {
  computer(daemon, { on: true, ...signedIn });
  // A real daemon always describes these three: none of them may draw a row here.
  daemon.config = [key("phone.bind", "Phone listener", ""), key("phone.allow_lan", "Allow the network", false), key("phone.public_url", "Public address", "")];
  const settings = await open(page, "Devices");
  await expect(settings.getByText("Reachable from your devices away from home.")).toBeVisible();
  const remote = settings.locator('[data-part="remote"]');
  const order = [
    remote.getByText("Fingerprint 0a0b0c0d."),
    remote.getByRole("switch", { name: AWAY }),
    ...(phoneTests ? [remote.getByRole("button", { name: "Pair a phone" })] : []),
    settings.getByRole("heading", { name: "Your other computers" }),
  ];
  const tops: number[] = [];
  for (const each of order) tops.push((await each.boundingBox())?.y ?? -1);
  expect([...tops].sort((a, b) => a - b)).toEqual(tops);
  await expect(settings.getByRole("listitem", { name: "Tower" })).toBeVisible();
  await expect(settings.getByRole("button", { name: "Show pairing code" })).toHaveCount(0);
  await expect(settings.getByRole("switch", { name: "Worker mode" })).toHaveCount(0);
  for (const name of ["Phone listener", "Allow the network", "Public address"]) await expect(settings.getByText(name, { exact: true })).toHaveCount(0);
  await expect(settings.getByText(/listener|\bport\b|\baddress/i)).toHaveCount(0);

  await settings.getByRole("button", { name: "Pair under Self-hosting" }).click();
  await expect(settings.getByRole("button", { name: "Show pairing code" })).toBeVisible();
  await expect(settings.getByRole("switch", { name: "Worker mode" })).toBeVisible();
});

test("signed out, Devices offers Sign in in place and names Self-hosting", async ({ page, daemon }) => {
  computer(daemon, { relay: RELAY });
  const settings = await open(page, "Devices");
  if (phoneTests) await expect(settings.getByText("A phone on the same network can also be set up under Self-hosting.").first()).toBeVisible();
  await expect(settings.getByRole("switch", { name: AWAY })).toBeDisabled();
  await settings.getByRole("button", { name: "Sign in", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: /sign in/i });
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(settings.getByRole("button", { name: "Sign in", exact: true })).toBeFocused();
});

test("turning it on asks once with what the relay sees, and Pair a phone then works", async ({ page, daemon }) => {
  computer(daemon, signedIn);
  const settings = await open(page, "Devices");
  const pair = settings.getByRole("button", { name: "Pair a phone" });
  if (phoneTests) await expect(pair).toBeDisabled();
  await settings.getByRole("switch", { name: AWAY }).click();
  const ask = page.getByRole("alertdialog", { name: "Use your devices away from home?" });
  await expect(ask).toContainText("metadata linked to your account");
  await ask.getByRole("button", { name: "I accept, turn on" }).click();
  await expect(settings.getByRole("switch", { name: AWAY })).toBeChecked();
  if (phoneTests) await expect(pair).toBeEnabled();
  expect(daemon.called("remote.enable")).toHaveLength(1);
});

test("without a relay address nothing is sent, and Pair a phone follows phone.bind", async ({ page, daemon }) => {
  computer(daemon, {});
  const settings = await open(page, "Devices");
  await expect(settings.getByText("Imperium Cloud is not open yet").first()).toBeVisible();
  await expect(settings.getByRole("switch", { name: AWAY })).toBeDisabled();
  await expect(settings.getByRole("button", { name: "Sign in", exact: true })).toBeDisabled();
  if (phoneTests) await expect(settings.getByRole("button", { name: "Pair a phone" })).toBeDisabled();
  await expect(settings.getByRole("button", { name: "Set up under Self-hosting" })).toBeVisible();
  expect(daemon.called("remote.enable")).toHaveLength(0);
});

if (phoneTests) {
  test("with phone.bind set, Pair a phone stays on without Imperium Cloud", async ({ page, daemon }) => {
    computer(daemon, {});
    daemon.config = [key("phone.bind", "Phone listener", "0.0.0.0:7681")];
    const settings = await open(page, "Devices");
    await expect(settings.getByRole("switch", { name: AWAY })).toBeDisabled();
    await expect(settings.locator('[data-part="remote"]').getByRole("button", { name: "Pair a phone" })).toBeEnabled();
  });

  for (const [value, expected] of [["", false], ["0.0.0.0:7681", true]] as const) {
    test(`Self-hosting keeps the phone's own network keys, ${expected ? "open when one is set" : "closed when none is"}`, async ({ page, daemon }) => {
      daemon.config = [key("phone.bind", "Phone listener", value), key("phone.allow_lan", "Allow the network", false), key("phone.public_url", "Public address", "")];
      const settings = await open(page, "Self-hosting");
      const group = settings.locator("details.self-hosting-network");
      await expect(group).toHaveJSProperty("open", expected);
      if (!expected) await group.getByText("Phone over your own network").click();
      for (const name of ["Phone listener", "Allow the network", "Public address"]) await expect(group.getByText(name, { exact: true })).toBeVisible();
      await expect(group).toContainText("without Imperium Cloud");
    });
  }

  test("revoking asks first and focus goes to the next phone", async ({ page, daemon }) => {
    computer(daemon, { on: true, ...signedIn });
    const settings = await open(page, "Devices");
    await settings.getByRole("button", { name: "Revoke First phone" }).click();
    expect(daemon.called("phone.revoke")).toHaveLength(0);
    await page.getByRole("button", { name: "Revoke", exact: true }).click();
    await expect(settings.getByRole("button", { name: "Revoke First phone" })).toHaveCount(0);
    await expect(settings.getByRole("button", { name: "Revoke Second phone" })).toBeFocused();
  });

  test("at 320 px and in forced colours the code and the link stay readable and the expiry is announced", async ({ page, daemon, native, browserName }) => {
    computer(daemon, { on: true, ...signedIn });
    native.on("phone_pair_link", () => ({ link: "imperium-pair:3?n=0a0b", expires_in_s: 120, modules: [[true, false], [false, true]] }));
    // Playwright's WebKit on Windows crashes on a resize that follows a view transition (opening
    // Settings is one). The layout is what is tested, so no motion.
    await page.emulateMedia({ reducedMotion: "reduce" });
    const settings = await open(page, "Devices");
    await page.emulateMedia({ forcedColors: "active" });
    await page.setViewportSize({ width: 320, height: 800 });
    await settings.getByRole("button", { name: "Pair a phone" }).click();
    const code = settings.getByRole("img", { name: /QR code of the pairing link/ });
    await expect(code).toBeVisible();
    // WebKit without forced colours exposes no computed forced-color-adjust value.
    if (browserName !== "webkit" || (await page.evaluate(() => CSS.supports("forced-color-adjust", "none")))) {
      await expect(code).toHaveCSS("forced-color-adjust", "none");
    }
    await expect(code.locator("rect")).toHaveCSS("fill", "rgb(255, 255, 255)");
    await expect(code.locator("path")).toHaveCSS("fill", "rgb(0, 0, 0)");
    const box = await code.boundingBox();
    expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(320);
    const link = await settings.getByRole("textbox", { name: "Pairing link" }).boundingBox();
    expect((link?.x ?? 0) + (link?.width ?? 0)).toBeLessThanOrEqual(320);
    await expect(settings.getByRole("status").filter({ hasText: "stays valid for 2 minutes" })).toBeVisible();
    await expectAccessible(page, "pairing a phone at 320 px");
  });
}

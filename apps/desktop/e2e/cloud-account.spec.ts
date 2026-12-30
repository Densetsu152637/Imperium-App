// Settings → Imperium Cloud and its dialog (journey SET-16),
// against a scripted daemon: not open, create, confirm, cancel, a browser that did not open, a
// failed sign-in and no network.

import type { Locator, Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import { RpcFailure, type FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 } });

const LIMITS = { per_session_micro: null, daily_micro: null, monthly_micro: null, allow_local_api: false };
const ACCOUNT = { email: "pat@example.com", provider: "google" };

function cloud(daemon: FakeDaemon, options: { available?: boolean; browser?: boolean } = {}) {
  const fake = { signedIn: false, poll: "pending", message: null as string | null, started: 0, declined: 0 };
  daemon.on("cloud.status", () => ({ signed_in: fake.signedIn, account: fake.signedIn ? ACCOUNT : null, key_hint: null, revocation_pending: false, limits: LIMITS, notices: [], available: options.available ?? true }));
  daemon.on("cloud.usage", () => ({ currency: "AUD", group_by: "account", rows: [], total_charged_micro: 0, total_charged_display: "" }));
  daemon.on("cloud.sign_in_start", (params) => {
    fake.started += 1;
    fake.poll = "pending";
    const loopback = (params as { flow: string }).flow === "loopback";
    return { sign_in_id: `s${fake.started}`, flow: loopback ? "loopback" : "device", authorization_url: loopback ? "https://example.test/authorize" : null, browser_opened: options.browser ?? true, user_code: loopback ? null : "ABCD-EFGH", verification_uri: loopback ? null : "https://example.test/code", verification_uri_complete: null, expires_in_s: 300 };
  });
  daemon.on("cloud.sign_in_poll", (params) => {
    const { confirm } = params as { confirm?: boolean };
    if (confirm === false) {
      fake.declined += 1;
      fake.poll = "declined";
    } else if (confirm === true) {
      fake.signedIn = true;
      fake.poll = "signed_in";
    }
    return { state: fake.poll, account: fake.poll === "awaiting_confirmation" ? ACCOUNT : null, message: fake.message };
  });
  return fake;
}

async function openCloud(page: Page): Promise<Locator> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Imperium Cloud" }).click();
  return settings;
}

const dialogOf = (page: Page) => page.getByRole("dialog", { name: "Create your Imperium account" });

test("while the cloud is not open both buttons are off and nothing is sent", async ({ page, daemon }) => {
  const fake = cloud(daemon, { available: false });
  const settings = await openCloud(page);
  await expect(settings.getByText("Imperium Cloud is not open yet")).toBeVisible();
  await expect(settings.getByText("Everything local works without an account.")).toBeVisible();
  await expect(settings.getByRole("button", { name: "Create account" })).toBeDisabled();
  await expect(settings.getByRole("button", { name: "Sign in" })).toBeDisabled();
  expect(fake.started).toBe(0);
});

test("create an account: terms, browser, confirm, signed in, and focus comes back on close", async ({ page, daemon }) => {
  const fake = cloud(daemon);
  const settings = await openCloud(page);
  await settings.getByRole("button", { name: "Create account" }).click();
  const dialog = dialogOf(page);
  await expect(dialog.locator("input[type=password]")).toHaveCount(0);
  await expectAccessible(page, "cloud-account");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(settings.getByRole("button", { name: "Create account" })).toBeFocused();
  await settings.getByRole("button", { name: "Create account" }).click();
  await dialog.getByRole("button", { name: "Accept and continue" }).click();
  await expect(dialog.getByRole("status")).toHaveText("Finish in your browser");
  await expect(dialog.getByRole("heading", { name: "Finish in your browser" })).toBeFocused();
  for (const name of ["Open again", "Copy link", "Use a code instead", "Cancel"]) await expect(dialog.getByRole("button", { name })).toBeVisible();
  await expect(dialog.getByText(/left$/)).toBeVisible();
  fake.poll = "awaiting_confirmation";
  await dialog.getByRole("button", { name: "Use this account" }).click();
  await expect(dialog).toHaveCount(0);
  for (const name of ["Open Devices", "Manage account", "Sign out"]) await expect(settings.getByRole("button", { name })).toBeVisible();
  await expect(settings.getByRole("button", { name: /Top up|Subscribe/ })).toHaveCount(0);
  await expect(settings.getByText(/apply to inference only. Hosting is separate/)).toBeVisible();
  let destination: unknown;
  daemon.on("cloud.open_top_up", (params) => {
    destination = params;
    return { opened: false, url: "https://example.test/portal" };
  });
  await settings.getByRole("button", { name: "Manage account" }).click();
  await expect(settings.getByText("Open this page in your browser: https://example.test/portal")).toBeVisible();
  expect(destination).toEqual({ page: "account" });
});

test("cancel, a closed browser, a code, a failure and no network each end with a way on", async ({ page, daemon }) => {
  const fake = cloud(daemon, { browser: false });
  const settings = await openCloud(page);
  await settings.getByRole("button", { name: "Create account" }).click();
  const dialog = dialogOf(page);
  const accept = () => dialog.getByRole("button", { name: "Accept and continue" }).click();
  const again = () => dialog.getByRole("button", { name: "Try again" }).click();
  await accept();
  await expect(dialog.getByText("The browser did not open.", { exact: false })).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog.getByText("Sign-in cancelled.", { exact: false })).toBeVisible();
  expect(fake.declined).toBe(1);
  await again();
  await accept();
  await dialog.getByRole("button", { name: "Use a code instead" }).click();
  await expect(dialog.getByText("ABCD-EFGH")).toBeVisible();
  fake.poll = "failed";
  fake.message = "the device code expired before it was approved; start again";
  await expect(dialog.getByText("the device code expired", { exact: false })).toBeVisible();
  daemon.on("cloud.sign_in_start", () => {
    throw new RpcFailure(-32603, "could not reach Imperium Cloud");
  });
  await again();
  await accept();
  await expect(dialog.getByText("could not reach Imperium Cloud", { exact: false })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Try again" })).toBeVisible();
});

test("a poll of the replaced sign-in does not end the one that asks for a code", async ({ page, daemon }) => {
  cloud(daemon);
  let replaced = false;
  daemon.on("cloud.sign_in_start", async (params) => {
    const device = (params as { flow: string }).flow === "device";
    if (device) {
      replaced = true;
      // Longer than the dialog's poll interval, so a tick falls while the code is on its way.
      await new Promise((resolve) => setTimeout(resolve, 2500));
    }
    return { sign_in_id: device ? "code" : "browser", flow: device ? "device" : "loopback", authorization_url: device ? null : "https://example.test/authorize", browser_opened: true, user_code: device ? "ABCD-EFGH" : null, verification_uri: device ? "https://example.test/code" : null, verification_uri_complete: null, expires_in_s: 300 };
  });
  daemon.on("cloud.sign_in_poll", (params) => {
    const old = (params as { sign_in_id: string }).sign_in_id === "browser";
    return { state: old && replaced ? "declined" : "pending", account: null, message: null };
  });
  const settings = await openCloud(page);
  await settings.getByRole("button", { name: "Create account" }).click();
  const dialog = dialogOf(page);
  await dialog.getByRole("button", { name: "Accept and continue" }).click();
  await dialog.getByRole("button", { name: "Use a code instead" }).click();
  await expect(dialog.getByText("ABCD-EFGH")).toBeVisible();
  await expect(dialog.getByRole("status")).toHaveText("Finish in your browser");
});

test("signing out with the gateway unreachable still says the key is to be revoked", async ({ page, daemon }) => {
  const fake = cloud(daemon);
  fake.signedIn = true;
  let pending = false;
  daemon.on("cloud.status", () => ({ signed_in: fake.signedIn, account: fake.signedIn ? ACCOUNT : null, key_hint: null, revocation_pending: pending, limits: LIMITS, notices: [], available: true }));
  daemon.on("cloud.sign_out", () => {
    fake.signedIn = false;
    pending = true;
    return { revocation_pending: true };
  });
  const settings = await openCloud(page);
  await settings.getByRole("button", { name: "Sign out" }).click();
  await page.getByRole("alertdialog", { name: "Sign out of Imperium Cloud?" }).getByRole("button", { name: "Sign out" }).click();
  await expect(settings.getByRole("button", { name: "Create account" })).toBeVisible();
  await expect(settings.getByText("revoked when the gateway can be reached", { exact: false })).toBeVisible();
});

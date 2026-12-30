// The account across the app (docs/journeys/onboarding/ONB-01-first-launch-and-connection.md):
// the title bar button, a narrow window and the first run's offer.

import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, SETTINGS, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";
import { openServers, pretendServer } from "./server-window.ts";

const LIMITS = { per_session_micro: null, daily_micro: null, monthly_micro: null, allow_local_api: false };

function cloud(daemon: FakeDaemon, signedIn: boolean) {
  daemon.on("cloud.status", () => ({ signed_in: signedIn, account: signedIn ? { email: "pat@example.com", provider: "google" } : null, key_hint: null, revocation_pending: false, limits: LIMITS, notices: [], available: true }));
  daemon.on("cloud.usage", () => ({ currency: "AUD", group_by: "account", rows: [{ group: "balance\tA$0.00", requests: 0, prompt_tokens: 0, completion_tokens: 0, charged_micro: 0, estimated: false }], total_charged_micro: 0, total_charged_display: "A$0.00" }));
}

test.describe("title bar", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("signed out it opens create account and sign in", async ({ page, daemon }) => {
    cloud(daemon, false);
    await openApp(page);
    await page.getByRole("banner").getByRole("button", { name: "Account" }).click();
    await page.getByRole("menuitem", { name: "Sign in" }).click();
    await expect(page.getByRole("dialog", { name: "Sign in to Imperium Cloud" })).toBeVisible();
  });

  test("signed in it shows the initial and a low balance in words", async ({ page, daemon }) => {
    cloud(daemon, true);
    await openApp(page);
    const button = page.getByRole("banner").getByRole("button", { name: /^Account, pat@example.com/ });
    await expect(button).toContainText("P · A$0.00 · Low balance");
    await button.click();
    await expect(page.getByRole("menuitem", { name: /Top up|Subscribe/ })).toHaveCount(0);
    for (const name of ["Account", "Devices", "Sign out"]) await expect(page.getByRole("menuitem", { name })).toBeVisible();
  });
});

test.describe("narrow window", () => {
  test.use({ viewport: { width: 400, height: 800 } });

  test("the account is in the Help menu and the bar does not overflow", async ({ page, daemon }) => {
    cloud(daemon, false);
    await openApp(page);
    const banner = page.getByRole("banner");
    await expect(banner.getByRole("button", { name: "Account" })).toHaveCount(0);
    expect(await banner.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await banner.getByRole("button", { name: "Help" }).click();
    await expect(page.getByRole("menuitem", { name: "Create account" })).toBeVisible();
  });
});

test.describe("first run", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { settings: { ...SETTINGS, tour: null } } });

  test("the account is one step, passed in one press", async ({ page, daemon }) => {
    cloud(daemon, false);
    await openApp(page);
    const tour = page.getByRole("dialog", { name: "Welcome to Imperium" });
    await tour.getByRole("button", { name: "Next" }).click();
    const step = page.getByRole("dialog", { name: "An account, if you want one" });
    await expect(step.getByRole("button", { name: "Create account" })).toBeVisible();
    await step.getByRole("button", { name: "Use Imperium without an account" }).click();
    await expect(page.getByRole("dialog", { name: "Environments and Home" })).toBeVisible();
  });

  test("without an account offer Next leaves Welcome", async ({ page, daemon }) => {
    cloud(daemon, true);
    await openApp(page);
    await page.getByRole("dialog", { name: "Welcome to Imperium" }).getByRole("button", { name: "Next" }).click();
    await expect(page.getByRole("dialog", { name: "Environments and Home" })).toBeVisible();
  });

  test("signing in from the account step goes on to the next step", async ({ page, daemon }) => {
    cloud(daemon, false);
    daemon.on("cloud.sign_in_start", () => ({ sign_in_id: "s1", flow: "loopback", authorization_url: "https://example.test/authorize", browser_opened: true, user_code: null, verification_uri: null, verification_uri_complete: null, expires_in_s: 300 }));
    daemon.on("cloud.sign_in_poll", (params) => {
      if ((params as { confirm?: boolean }).confirm !== true) return { state: "awaiting_confirmation", account: { email: "pat@example.com", provider: "google" }, message: null };
      cloud(daemon, true);
      return { state: "signed_in", account: null, message: null };
    });
    await openApp(page);
    await page.getByRole("dialog", { name: "Welcome to Imperium" }).getByRole("button", { name: "Next" }).click();
    await page.getByRole("dialog", { name: "An account, if you want one" }).getByRole("button", { name: "Create account" }).click();
    const signIn = page.getByRole("dialog", { name: "Create your Imperium account" });
    await signIn.getByRole("button", { name: "Accept and continue" }).click();
    await signIn.getByRole("button", { name: "Use this account" }).click();
    await expect(signIn).toHaveCount(0);
    await expect(page.getByRole("dialog", { name: "Environments and Home" })).toBeVisible();
  });
});

test.describe("a window on a server", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("shows no account button", async ({ page, daemon, native }) => {
    cloud(daemon, true);
    await pretendServer(native, daemon);
    native.on("remote_profiles", () => ({ ssh: false, profiles: [{ name: "example", target: { kind: "tls", url: "wss://example.test/rpc", pin: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=" } }] }));
    await openApp(page);
    const settings = await openServers(page);
    await settings.getByRole("button", { name: "Connect to example" }).click();
    await expect(page.getByRole("banner").getByText("Server")).toBeVisible();
    await expect(page.getByRole("banner").getByRole("button", { name: /^Account/ })).toHaveCount(0);
  });
});

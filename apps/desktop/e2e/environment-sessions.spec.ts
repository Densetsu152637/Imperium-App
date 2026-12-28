// How an environment's sessions start (UX1/ENV-2): the Sessions part of the environment window
// (under General), and the new-session panel that follows it.

import type { Locator, Page } from "@playwright/test";

import type { ConfigEntry } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { fakeEnvironmentSessions, fakeHarnesses } from "./fake-harnesses.ts";
import { expect, test } from "./fixtures.ts";
import { choose, openApp, panel } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

const CODE_MODE = "Code mode (agents may run small scripts)";

const codeModeEntry = (description: string): ConfigEntry => ({
  key: "harness.code_mode",
  section: "harness",
  label: "Code mode",
  description,
  kind: "enum",
  options: ["off", "on", "auto"],
  default: "off",
  value: "off",
  source: "default",
  restart: false,
});

async function editDemo(page: Page): Promise<Locator> {
  await panel(page, "Projects").getByRole("button", { name: "More for demo", exact: true }).click();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
  const sections = page.getByRole("button", { name: "Sessions", exact: true });
  const dialog = page.getByRole("dialog").filter({ has: sections });
  await dialog.getByRole("button", { name: "Sessions", exact: true }).click();
  return dialog;
}

test("an environment set to Code and Consul starts the next session on Consul", async ({ page, daemon }) => {
  fakeHarnesses(daemon);
  fakeEnvironmentSessions(daemon);
  daemon.config = [codeModeEntry("Offer run_script.")];
  await openApp(page);
  const dialog = await editDemo(page);
  await expect(dialog.getByRole("combobox", { name: "New sessions start in", exact: true })).toHaveText(/Follow Settings \(now: Code\)/);
  await expect(dialog.getByRole("combobox", { name: "Ratio profile", exact: true })).toHaveText(/Follow Settings \(now: Default\)/);
  await expect(dialog.getByRole("combobox", { name: CODE_MODE, exact: true })).toHaveText(/Follow Settings \(now: Off\)/);
  await expectAccessible(page, "environment-sessions");
  await choose(page, dialog, "New sessions start in", /^Code/);
  await choose(page, dialog, "Ratio profile", /^Consul/);
  await choose(page, dialog, CODE_MODE, /^On/);
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect.poll(() => daemon.called("environments.update")).toEqual([
    expect.objectContaining({ id: "env-demo", sessions: { mode: "code", profile: "consul", code_mode: "on" } }),
  ]);

  await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
  const session = panel(page, "Session");
  await expect(session.getByRole("combobox", { name: "Profile", exact: true })).toHaveText(/Consul/);
  await session.getByRole("button", { name: "Start session" }).click();
  await expect(session.getByText("Consul profile")).toBeVisible();
  // The untouched picker sends nothing: the daemon applies the environment's record.
  expect(daemon.called("session.create")).toEqual([{ environment_id: "env-demo" }]);
});

test("with Ratio off the profile is disabled, and a missing worker is named; unsaved changes ask on close", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { enabled: false });
  daemon.config = [codeModeEntry("Offer run_script. Not available: the worker (imperium-script) is not installed beside the daemon.")];
  await page.setViewportSize({ width: 600, height: 800 });
  await openApp(page);
  const dialog = await editDemo(page);
  const profile = dialog.getByRole("combobox", { name: "Ratio profile", exact: true });
  await expect(profile).toBeDisabled();
  await expect(profile).toHaveAccessibleDescription(/Ratio profiles are off in your settings/);
  await expect(dialog.getByRole("note").filter({ hasText: "installed beside Imperium Core" })).toBeVisible();
  await expect(dialog.getByRole("combobox", { name: "New sessions start in", exact: true })).toHaveText(/now: Chat/);
  expect(await dialog.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  // By keyboard: open, move to the next choice, pick it.
  await dialog.getByRole("combobox", { name: CODE_MODE, exact: true }).focus();
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(dialog.getByRole("combobox", { name: CODE_MODE, exact: true })).toHaveText(/^On/);
  await page.keyboard.press("Escape");
  await expect(page.getByText("Discard changes?")).toBeVisible();
  await page.getByRole("button", { name: "Keep editing", exact: true }).click();
  // Open Settings leaves the window, so the unsaved change is asked about first.
  await expect(dialog.getByRole("button", { name: "Open Settings", exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Open Settings", exact: true }).click();
  await page.getByRole("button", { name: "Discard changes", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(settings.getByRole("heading", { name: "Agents", exact: true })).toBeVisible();
  await expect(dialog).toHaveCount(0);
});

// The Ratio profile picker's other states (PROFILE-PICK; J20 in journeys/profiles.ts is the main
// journey): Ratio off, the settings default, a default that cannot run, an untouched default in an
// environment that turned Ratio off, a refusal on a connection that is not the local socket,
// another rejection, the Settings rows, and each state's axe pass and screenshot in dark and light
// (test-results/profile-picker/<browser>-<state>-<scheme>.png).

import { join } from "node:path";

import type { Page } from "@playwright/test";

import type { ConfigEntry } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { INVALID_PARAMS, RpcFailure, type FakeDaemon } from "./fake-daemon.ts";
import { fakeHarnesses } from "./fake-harnesses.ts";
import { expect, test } from "./fixtures.ts";
import { choose, openApp, panel } from "./journeys/journey.ts";

// The app's own default arrangement (as journeys.spec.ts opens it), so the session column has its height.
test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

/** Opens the new-session composer; its Profile picker and first-message box. */
async function newSession(page: Page) {
  await openApp(page);
  await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
  const session = panel(page, "Session");
  await expect(session.getByRole("heading", { name: "New session" })).toBeVisible();
  return { session, picker: session.getByRole("combobox", { name: "Profile", exact: true }) };
}

const entry = (key: string, label: string, kind: ConfigEntry["kind"], value: unknown, fallback: unknown, description: string): ConfigEntry => ({
  key,
  section: key.split(".")[0],
  label,
  description,
  kind,
  options: [],
  default: fallback,
  value,
  source: value === fallback ? "default" : "user",
  restart: false,
});

/** `ratio.enabled` and `harness.select` as `config.describe` lists them. */
const RATIO_ENTRIES = (enabled: boolean): ConfigEntry[] => [
  entry("ratio.enabled", "Ratio profiles", "bool", enabled, true, "Let sessions run a Ratio profile (Emperor, Consul, or one of your own) instead of Imperium's own agent loop."),
  entry("harness.select", "Default profile", "string", null, null, "The Ratio profile new sessions start on; a pick in the new-session picker is for that session only."),
];

test("with ratio.enabled off the picker is disabled, names the setting, and no harness is sent", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { enabled: false, select: "emperor" });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveAttribute("aria-disabled", "true");
  await expect(picker).toHaveAccessibleDescription(/Settings → Agents → Ratio profiles/);
  const note = session.getByRole("note").filter({ hasText: "Off in your settings: Settings → Agents → Ratio profiles" });
  await expect(note).toBeVisible();
  await picker.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("listbox", { name: "Profile" })).toHaveCount(0);
  await session.getByRole("button", { name: "Start session" }).click();
  await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo" }]);
});

test("Open Settings beside the off picker opens Settings on Agents", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { enabled: false });
  daemon.config = RATIO_ENTRIES(false);
  const { session } = await newSession(page);
  await session.getByRole("note").getByRole("button", { name: "Open Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(settings.getByRole("heading", { name: "Agents", exact: true })).toBeVisible();
  await expect(settings.getByRole("switch", { name: "Ratio profiles" })).not.toBeChecked();
});

test("an untouched default is left to the daemon, which starts native where an environment turned Ratio off", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "emperor" });
  // The environment's own file turned Ratio off: an explicit profile is refused, the default degrades.
  const create = daemon.handler("session.create");
  daemon.on("session.create", (params) => {
    if ((params as { profile?: string }).profile !== undefined) {
      throw new RpcFailure(INVALID_PARAMS, "ratio.enabled is off in this environment's configuration");
    }
    return create?.(params);
  });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveText(/Emperor/);
  await session.getByRole("button", { name: "Start session" }).click();
  await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo" }]);
  await expect(session.getByLabel("First message")).toHaveCount(0);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("the picker starts on the settings default, and picking another leaves the setting alone", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "consul" });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveText(/Consul/);
  await picker.click();
  await expect(page.getByRole("listbox", { name: "Profile" }).getByRole("option", { name: /^Consul/ })).toContainText("Your default");
  await page.getByRole("listbox", { name: "Profile" }).getByRole("option", { name: /^Native/ }).click();
  await session.getByRole("button", { name: "Start session" }).click();
  await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo", profile: "native" }]);
  expect(daemon.called("config.set")).toEqual([]);
  // The native loop is no profile: nothing is named under the message box.
  await expect(session.getByText(/ profile$/)).toHaveCount(0);
});

test("a default that cannot run a session starts the picker on native and says so", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "aedile" });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveText(/Native/);
  await expect(session.getByRole("note").filter({ hasText: "Your default profile, Aedile, cannot run a session" })).toBeVisible();
});

test("refused on a connection that is not the local socket: the session runs native and the refusal is shown", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { refuseProfiles: true });
  const { session } = await newSession(page);
  await choose(page, session, "Profile", /^Emperor/);
  await session.getByRole("button", { name: "Start session" }).click();
  const toast = page.getByRole("alert").filter({ hasText: "Emperor was not used" });
  await expect(toast).toContainText("only a process of your own on the local socket may select a session's harness");
  await expect(toast).not.toContainText("-32005");
  expect(daemon.called("session.create")).toEqual([
    { environment_id: "env-demo", profile: "emperor" },
    { environment_id: "env-demo", profile: "native" },
  ]);
  await expect(session.getByText("Emperor profile")).toHaveCount(0);
});

test("any other rejection shows the daemon's error and creates no session", async ({ page, daemon }) => {
  fakeHarnesses(daemon);
  daemon.on("session.create", () => {
    throw new RpcFailure(INVALID_PARAMS, "user:emperor does not compile: main.ratio:3: unknown name");
  });
  const { session } = await newSession(page);
  await choose(page, session, "Profile", /^Emperor/);
  await session.getByRole("button", { name: "Start session" }).click();
  await expect(session.getByRole("alert").filter({ hasText: "does not compile" })).toBeVisible();
  expect(daemon.called("session.create")).toEqual([{ environment_id: "env-demo", profile: "emperor" }]);
  await expect(session.getByRole("heading", { name: "New session" })).toBeVisible();
});

/** The two Ratio settings as `config.describe` lists them, `config.set` answered; opens Settings → Agents. */
async function agentSettings(page: Page, daemon: FakeDaemon) {
  daemon.config = RATIO_ENTRIES(true);
  daemon.on("config.set", (params) => {
    const { key, value } = params as { key: string; value: unknown };
    const changed = daemon.config.find((one) => one.key === key)!;
    return { entry: { ...changed, value, source: value === null ? "default" : "user" }, restart: false, overridden: false };
  });
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Agents and workflow", exact: true }).click();
  await expect(settings.getByRole("combobox", { name: "Default profile" })).toBeEnabled();
  return settings;
}

test("Settings → Agents edits the default profile and Ratio's switch", async ({ page, daemon }) => {
  fakeHarnesses(daemon);
  const settings = await agentSettings(page, daemon);
  const select = settings.getByRole("combobox", { name: "Default profile" });
  await expect(select).toHaveText(/Native/);
  await select.click();
  const list = page.getByRole("listbox", { name: "Default profile" });
  await expect(list.getByRole("option")).toHaveText([/^Native/, /^Consul/, /^Emperor/]);
  await list.getByRole("option", { name: /^Emperor/ }).click();
  await expect.poll(() => daemon.called("config.set")).toEqual([{ key: "harness.select", value: "emperor" }]);
  await expect(select).toHaveText(/Emperor/);
  await settings.getByRole("switch", { name: "Ratio profiles" }).click();
  await expect.poll(() => daemon.called("config.set").at(-1)).toEqual({ key: "ratio.enabled", value: false });
});

/** Each state the picker can be seen in, set up and shown; then checked with axe and saved in both themes. */
const STATES: Record<string, (page: Page, daemon: FakeDaemon) => Promise<void>> = {
  open: async (page, daemon) => {
    fakeHarnesses(daemon, { select: "emperor" });
    const { picker } = await newSession(page);
    await picker.click();
    await expect(page.getByRole("listbox", { name: "Profile" })).toBeVisible();
  },
  off: async (page, daemon) => {
    fakeHarnesses(daemon, { enabled: false });
    const { session } = await newSession(page);
    await expect(session.getByRole("note").filter({ hasText: "Off in your settings" })).toBeVisible();
  },
  "default-unavailable": async (page, daemon) => {
    fakeHarnesses(daemon, { select: "aedile" });
    const { session } = await newSession(page);
    await expect(session.getByRole("note").filter({ hasText: "cannot run a session" })).toBeVisible();
  },
  "footer-badge": async (page, daemon) => {
    fakeHarnesses(daemon);
    const { session } = await newSession(page);
    await choose(page, session, "Profile", /^Emperor/);
    await session.getByRole("button", { name: "Start session" }).click();
    await expect(session.getByText("Emperor profile")).toBeVisible();
  },
  "settings-rows": async (page, daemon) => {
    fakeHarnesses(daemon);
    const settings = await agentSettings(page, daemon);
    await settings.getByRole("combobox", { name: "Default profile" }).scrollIntoViewIfNeeded();
  },
};

for (const [state, show] of Object.entries(STATES)) {
  for (const scheme of ["dark", "light"] as const) {
    test(`the ${state} state is accessible in ${scheme} (screenshot)`, async ({ page, daemon }, testInfo) => {
      await page.emulateMedia({ colorScheme: scheme });
      await show(page, daemon);
      // As the Appearance setting sets it (matrix.ts does the same).
      await page.evaluate((value) => {
        document.documentElement.dataset.theme = value;
      }, scheme);
      await expectAccessible(page, `profile-picker-${state}`);
      await page.screenshot({ path: join(testInfo.project.outputDir, "profile-picker", `${testInfo.project.name}-${state}-${scheme}.png`) });
    });
  }
}

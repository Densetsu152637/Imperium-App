// The Settings window's rework (UX-REWORK/settings-1): unsaved drafts survive a change of pane and
// are asked about before Settings closes (S-06); one set of permission-mode names (S-18); Reset app
// settings asks and can be undone (S-08); rows that need a restart say so (F-03); the long panes
// have sub-headings and no raw keys (S-19, S-20); and the panes pass axe in the light theme (F-05).
// Screenshots go to test-results/settings/<browser>-<state>.png.

import { join } from "node:path";

import type { Locator, Page } from "@playwright/test";

import type { ApiStatus, BudgetsResult, ConfigEntry, ConfigSetResult, PermissionsResult, PermissionSet } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { RpcFailure } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { choose, openApp } from "./journeys/journey.ts";
import { TOUR_STEPS } from "../src/tour/tourSteps.ts";
import { CONFIG_SECTIONS, PREFIX_PANES, SECTION_PANES, SETTINGS_PAGES, paneOf } from "../src/settings/sections.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

const entry = (key: string, label: string, kind: ConfigEntry["kind"], value: unknown, fallback: unknown, extra: Partial<ConfigEntry> = {}): ConfigEntry => ({
  key,
  section: key.split(".")[0],
  label,
  description: `What ${label.toLowerCase()} does.`,
  kind,
  options: [],
  default: fallback,
  value,
  source: value === fallback ? "default" : "user",
  restart: false,
  ...extra,
});

/** A few keys of the Agents and Permissions panes, as `config.describe` lists them. */
const ENTRIES: ConfigEntry[] = [
  entry("agents.max_steps", "Steps per turn", "integer", 0, 0, { restart: true }),
  entry("agents.loop_detection", "Loop detection", "bool", true, true),
  entry("context.auto_compact_at", "Compact at", "number", 0.8, 0.8),
  entry("harness.hints", "Ambiguity hints", "bool", true, true, { restart: true }),
  entry("escalation.threshold", "Escalation threshold", "integer", 3, 3),
  entry("permissions.mode", "Permission mode", "enum", "default", "default", { options: ["ask", "default", "auto", "accept_edits", "plan", "dont_ask", "full"] }),
  entry("permissions.accept_edits_commands", "Accept edits runs file commands", "bool", false, false),
];

async function openSettings(page: Page): Promise<Locator> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  return page.getByRole("dialog", { name: "Settings" });
}

const nav = (settings: Locator) => settings.getByRole("navigation", { name: "Settings sections" });
/** A sidebar entry by its exact name (Agents is not Changes by agents). */
const pane = (settings: Locator, name: string) => nav(settings).getByRole("button", { name, exact: true });

async function shot(page: Page, browser: string, state: string): Promise<void> {
  // A change of pane cross-fades (viewTransition): wait for it, or the picture is the old pane.
  await expect
    .poll(() => page.evaluate(() => document.getAnimations().filter((animation) => String((animation.effect as KeyframeEffect | null)?.pseudoElement ?? "").startsWith("::view-transition")).length))
    .toBe(0);
  await page.screenshot({ path: join("test-results", "settings", `${browser}-${state}.png`) });
}

/** Answers `permissions.get` and `permissions.set` like the daemon, keeping what was saved. */
function fakePermissions(daemon: { on: (method: string, handler: (params: unknown) => unknown) => unknown }) {
  let saved: PermissionSet = { grants: [], rules: [] };
  daemon.on("permissions.get", (): PermissionsResult => ({ global: saved, presets: [] }));
  daemon.on("permissions.set", (params): PermissionsResult => {
    saved = params as PermissionSet;
    return { global: saved, presets: [] };
  });
}

test("text typed in the search right after choosing a section is kept", async ({ page, daemon }) => {
  daemon.config = ENTRIES;
  // The browser applies a view transition's change a frame later; a slow one shows what comes between.
  await page.addInitScript(() => {
    const late = document as unknown as { startViewTransition: (update: () => void) => unknown };
    late.startViewTransition = (update) => {
      setTimeout(update, 600);
      return {};
    };
  });
  const settings = await openSettings(page);
  const search = settings.getByRole("searchbox", { name: "Search settings" });
  await nav(settings).getByRole("button", { name: "Permissions" }).click();
  await search.fill("theme");
  await page.waitForTimeout(1_000);
  await expect(search).toHaveValue("theme");
  await expect(settings.getByRole("heading", { name: "Search", level: 2 })).toBeVisible();

  // Choosing a section still ends a search that was there before.
  await nav(settings).getByRole("button", { name: "Daemon" }).click();
  await expect(search).toHaveValue("");
  await expect(settings.getByRole("heading", { name: "Daemon", level: 2 })).toBeVisible();
});

test("an added path survives a change of pane, and closing asks: keep editing, then save and close", async ({ page, daemon, browserName }) => {
  fakePermissions(daemon);
  const settings = await openSettings(page);
  await nav(settings).getByRole("button", { name: "Permissions" }).click();
  await settings.getByRole("textbox", { name: "Path to grant" }).fill("/work/shared");
  await settings.getByRole("button", { name: "Add path" }).click();
  await expect(settings.getByRole("list", { name: "Granted paths" })).toContainText("/work/shared");

  // Another pane and back: the draft is still there, and the sidebar marks the pane.
  await nav(settings).getByRole("button", { name: "Daemon" }).click();
  await expect(nav(settings).getByRole("button", { name: /Permissions/ })).toContainText("Unsaved");
  await nav(settings).getByRole("button", { name: /Permissions/ }).click();
  await expect(settings.getByRole("list", { name: "Granted paths" })).toContainText("/work/shared");
  await expect(settings.getByRole("tabpanel").getByRole("button", { name: "Save", exact: true })).toBeEnabled();

  // Esc asks instead of closing; Keep editing (which has focus) leaves everything as it was.
  await page.keyboard.press("Escape");
  const question = settings.getByRole("alertdialog", { name: "Save changes?" });
  await expect(question).toContainText("Permissions has changes that are not saved.");
  await expect(question.getByRole("button", { name: "Keep editing" })).toBeFocused();
  await shot(page, browserName, "unsaved-question");
  await expectAccessible(page, "settings: unsaved question");
  await question.getByRole("button", { name: "Keep editing" }).click();
  await expect(question).toHaveCount(0);
  await expect(settings).toBeVisible();

  // Esc while asking keeps editing too.
  await page.keyboard.press("Escape");
  await expect(question).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(question).toHaveCount(0);
  await expect(settings).toBeVisible();

  // Save and close saves the draft through the app's own connection, then closes.
  await settings.getByRole("button", { name: "Close settings" }).click();
  await question.getByRole("button", { name: "Save and close" }).click();
  await expect(settings).toHaveCount(0);
  const sets = daemon.called<PermissionSet>("permissions.set");
  expect(sets.map((call) => call.grants.map((grant) => grant.path))).toEqual([["/work/shared"]]);
});

test("Discard closes without saving, and a clean Settings closes on Esc at once", async ({ page, daemon }) => {
  fakePermissions(daemon);
  const settings = await openSettings(page);
  await nav(settings).getByRole("button", { name: "Permissions" }).click();
  await settings.getByRole("textbox", { name: "Path to grant" }).fill("/work/shared");
  await settings.getByRole("button", { name: "Add path" }).click();
  await expect(pane(settings, "Permissions Unsaved")).toBeVisible();
  await page.keyboard.press("Escape");
  await settings.getByRole("alertdialog", { name: "Save changes?" }).getByRole("button", { name: "Discard" }).click();
  await expect(settings).toHaveCount(0);
  expect(daemon.called("permissions.set")).toEqual([]);

  // Opened again: nothing unsaved, so Esc closes without a question.
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  await expect(settings).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(settings).toHaveCount(0);
});

test("a budget edit survives a change of pane and is named in the question", async ({ page, daemon }) => {
  daemon.on(
    "budgets.set",
    (params): BudgetsResult => ({ settings: params as BudgetsResult["settings"], status: [] }),
  );
  const settings = await openSettings(page);
  await nav(settings).getByRole("button", { name: /^Budgets/ }).click();
  await settings.getByRole("spinbutton", { name: "Month resets on day" }).fill("15");
  await pane(settings, "Appearance").click();
  await nav(settings).getByRole("button", { name: /^Budgets/ }).click();
  await expect(settings.getByRole("spinbutton", { name: "Month resets on day" })).toHaveValue("15");
  await page.keyboard.press("Escape");
  await expect(settings.getByRole("alertdialog", { name: "Save changes?" })).toContainText("Budgets has changes that are not saved.");
});

test("the permission mode has the footer's names and descriptions, and a no-op switch is not offered", async ({ page, daemon, browserName }) => {
  daemon.config = ENTRIES;
  const settings = await openSettings(page);
  await nav(settings).getByRole("button", { name: "Permissions" }).click();
  const mode = settings.getByRole("combobox", { name: "Permission mode" });
  await expect(mode).toHaveText("Ask by rules");
  await mode.click();
  const list = page.getByRole("listbox", { name: "Permission mode" });
  const options = list.getByRole("option");
  const expected = ["Plan only", "Don't ask", "Ask every time", "Ask by rules", "Auto", "Accept edits", "Full access"];
  await expect(options).toHaveCount(expected.length);
  for (const [index, name] of expected.entries()) await expect(options.nth(index)).toContainText(name);
  await expect(list.getByRole("option", { name: /Ask by rules/ })).toContainText("Writes and commands ask unless a rule allows them");
  await expect(list.getByRole("option", { name: /^ask$/ })).toHaveCount(0);
  await shot(page, browserName, "permission-mode");
  await page.keyboard.press("Escape");
  await expect(settings.getByText("accept_edits runs file commands")).toHaveCount(0);
});

test("Agents is grouped under sub-headings, shows no raw keys, and marks rows that need a restart", async ({ page, daemon, browserName }) => {
  daemon.config = ENTRIES;
  daemon.on("config.set", (params) => {
    const { key, value } = params as { key: string; value: unknown };
    const changed = ENTRIES.find((row) => row.key === key);
    return { entry: { ...changed, value, source: "user" }, restart: changed?.restart ?? false, overridden: false };
  });
  const settings = await openSettings(page);
  await pane(settings, "Agents and workflow").click();
  for (const heading of ["Agent loop", "Context", "Small-model aids", "Escalation"]) {
    await expect(settings.getByRole("heading", { name: heading, level: 3 })).toBeVisible();
  }
  await expect(settings.getByText("(agents.max_steps)")).toHaveCount(0);
  const loop = settings.getByRole("region", { name: "Agent loop" });
  await expect(loop.getByText("Needs restart")).toHaveCount(1);
  await shot(page, browserName, "agents-grouped");

  await settings.getByRole("spinbutton", { name: "Steps per turn" }).fill("40");
  await settings.getByRole("spinbutton", { name: "Steps per turn" }).press("Enter");
  await expect(settings.getByText("Restart to apply")).toBeVisible();
  // In a browser this app does not run imperium-core: no Restart now, and the way is named.
  await expect(settings.getByText(/Restart it from the desktop app or where it runs/)).toBeVisible();
});

test("Reset app settings asks first, and Undo brings the settings back", async ({ page, browserName }) => {
  const settings = await openSettings(page);
  await nav(settings).getByRole("button", { name: "Appearance" }).click();
  await choose(page, settings, "Density", "Compact");
  await nav(settings).getByRole("button", { name: "Data and changes" }).click();
  await settings.getByRole("button", { name: "Reset…" }).click();

  // The question names what changes; Cancel leaves it alone.
  const question = page.getByRole("alertdialog", { name: "Reset app settings?" });
  await expect(question).toContainText("1 app setting goes back to the default: Density.");
  await expect(question).toContainText("Kept: mods you turned on or off, favourite and hidden models");
  await shot(page, browserName, "reset-question");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(question).toHaveCount(0);
  await expect(settings).toBeVisible();
  await expect(settings.getByRole("button", { name: "Reset…" })).toBeEnabled();

  await settings.getByRole("button", { name: "Reset…" }).click();
  await question.getByRole("button", { name: "Reset app settings" }).click();
  await expect(settings.getByText("App settings reset to their defaults.")).toBeVisible();
  await expect(settings.getByRole("button", { name: "Reset…" })).toBeDisabled();
  await settings.getByRole("button", { name: "Undo" }).click();
  await nav(settings).getByRole("button", { name: "Appearance" }).click();
  await expect(settings.getByRole("combobox", { name: "Density" })).toHaveText("Compact");
});

/** Opens Permissions and adds a path, so Permissions holds a draft. */
async function permissionsDraft(page: Page): Promise<Locator> {
  const settings = await openSettings(page);
  await pane(settings, "Permissions").click();
  await settings.getByRole("textbox", { name: "Path to grant" }).fill("/work/shared");
  await settings.getByRole("button", { name: "Add path" }).click();
  await expect(pane(settings, "Permissions Unsaved")).toBeVisible();
  return settings;
}

const question = (settings: Locator) => settings.getByRole("alertdialog", { name: "Save changes?" });

test("the Settings shortcut asks before closing with a draft; dismissing puts focus back", async ({ page, daemon }) => {
  fakePermissions(daemon);
  const settings = await permissionsDraft(page);
  const field = settings.getByRole("textbox", { name: "Path to grant" });
  await field.focus();
  await page.keyboard.press("Control+Comma");
  await expect(question(settings)).toBeVisible();
  await expect(question(settings)).toHaveAccessibleDescription("Permissions has changes that are not saved.");
  await page.keyboard.press("Escape");
  await expect(question(settings)).toHaveCount(0);
  await expect(field).toBeFocused();
  // Asked again, Discard closes.
  await page.keyboard.press("Control+Comma");
  await question(settings).getByRole("button", { name: "Discard" }).click();
  await expect(settings).toHaveCount(0);
  expect(daemon.called("permissions.set")).toEqual([]);
});

test("Extensions opens over Settings and closing returns there; Take the tour asks first with a draft", async ({ page, daemon }) => {
  fakePermissions(daemon);
  const settings = await permissionsDraft(page);
  await pane(settings, "Connectors").click();
  const launcher = settings.getByRole("button", { name: "Open Extensions" });
  await launcher.press("Enter");
  const extensions = page.getByRole("dialog", { name: "Extensions" });
  for (const tab of ["Connectors", "Plugins", "Skills", "Marketplaces", "Trust"]) await expect(extensions.getByRole("tab", { name: tab, exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(extensions).toHaveCount(0);
  await expect(launcher).toBeFocused();

  await pane(settings, "Updates and about").click();
  await settings.getByRole("button", { name: "Take the tour" }).click();
  await expect(question(settings)).toBeVisible();
  await question(settings).getByRole("button", { name: "Save and close" }).click();
  await expect(settings).toHaveCount(0);
  await expect(page.getByRole("dialog", { name: TOUR_STEPS[0].title })).toBeVisible();
  expect(daemon.called<PermissionSet>("permissions.set").map((call) => call.grants.map((grant) => grant.path))).toEqual([["/work/shared"]]);
});

test("a draft and its Unsaved mark survive imperium-core going away, and closing still asks", async ({ page, daemon }) => {
  fakePermissions(daemon);
  const settings = await permissionsDraft(page);
  daemon.drop();
  await expect(settings.getByText("Your unsaved changes are kept; save them once it is back.")).toBeVisible();
  await expect(settings.getByRole("list", { name: "Granted paths" })).toContainText("/work/shared");
  await expect(pane(settings, "Permissions Unsaved")).toBeVisible();
  // Still guarded while away: closing asks, and Keep editing keeps the draft.
  await page.keyboard.press("Escape");
  await expect(question(settings)).toBeVisible();
  await question(settings).getByRole("button", { name: "Keep editing" }).click();
  await expect(settings.getByRole("list", { name: "Granted paths" })).toContainText("/work/shared");
});

test("a save that fails during Save and close keeps Settings open on that pane with the reason", async ({ page, daemon }) => {
  daemon.on("permissions.get", (): PermissionsResult => ({ global: { grants: [], rules: [] }, presets: [] }));
  daemon.on("permissions.set", () => {
    throw new RpcFailure(-32602, "path must be absolute");
  });
  const settings = await permissionsDraft(page);
  await pane(settings, "Appearance").click();
  await page.keyboard.press("Escape");
  await question(settings).getByRole("button", { name: "Save and close" }).click();
  await expect(settings).toBeVisible();
  await expect(settings.getByRole("heading", { name: "Permissions", level: 2 })).toBeVisible();
  await expect(settings.getByRole("alert").filter({ hasText: "path must be absolute" })).toBeVisible();
  await expect(settings.getByRole("list", { name: "Granted paths" })).toContainText("/work/shared");
});

test("a typed API port is a draft; a second click on the close button discards it", async ({ page, daemon }) => {
  let status: ApiStatus = { enabled: true, running: false, bind: "127.0.0.1", port: 11500, allow_lan: false, base_url: null, expose: [], error: null, models: [] };
  daemon.on("api.get", () => status);
  daemon.on("api.set", (params) => (status = { ...status, ...(params as Partial<ApiStatus>) }));
  const settings = await openSettings(page);
  await pane(settings, "Self-hosting").click();
  await settings.getByRole("spinbutton", { name: "API port" }).fill("11600");
  await expect(pane(settings, "Self-hosting Unsaved")).toBeVisible();
  await settings.getByRole("button", { name: "Close settings" }).click();
  await expect(question(settings)).toContainText("API has changes that are not saved.");
  await settings.getByRole("button", { name: "Close settings" }).click();
  await expect(settings).toHaveCount(0);
  expect(daemon.called("api.set")).toEqual([]);
});

test.describe("dark theme", () => {
  test.use({ colorScheme: "dark" });

  test("the draft question, the Unsaved mark, Needs restart and the reset notice pass axe", async ({ page, daemon }) => {
    fakePermissions(daemon);
    daemon.config = ENTRIES;
    const settings = await permissionsDraft(page);
    await page.keyboard.press("Escape");
    await expect(question(settings)).toBeVisible();
    await expectAccessible(page, "settings dark: draft question");
    await question(settings).getByRole("button", { name: "Keep editing" }).click();
    await pane(settings, "Agents and workflow").click();
    await expect(settings.getByText("Needs restart").first()).toBeVisible();
    await expectAccessible(page, "settings dark: Agents with Needs restart");
    await pane(settings, "Appearance").click();
    await choose(page, settings, "Density", "Compact");
    await pane(settings, "Data and changes").click();
    await settings.getByRole("button", { name: "Reset…" }).click();
    await expectAccessible(page, "settings dark: reset question");
    await page.getByRole("alertdialog", { name: "Reset app settings?" }).getByRole("button", { name: "Reset app settings" }).click();
    await expect(settings.getByRole("button", { name: "Undo" })).toBeVisible();
    await expectAccessible(page, "settings dark: after reset");
  });
});

/**
 * One daemon row for every pane made of daemon settings, beside ENTRIES, so the sidebar shows every
 * pane SETTINGS_SECTIONS lists and the axe pass below reaches all of them.
 */
const EVERY_PANE: ConfigEntry[] = [
  ...ENTRIES,
  ...Object.keys(CONFIG_SECTIONS)
    .filter((id) => !ENTRIES.some((row) => paneOf(row) === `config:${id}`))
    .map((id) => {
      // A runtime's section shows when the user set one of its keys.
      const prefix = Object.entries(PREFIX_PANES).find(([, pane]) => pane === `config:${id}`)?.[0];
      if (prefix) return entry(`${prefix}example_switch`, `Example switch for ${CONFIG_SECTIONS[id]}`, "bool", false, false, { source: "user" });
      const section = Object.entries(SECTION_PANES).find(([, pane]) => pane === `config:${id}`)?.[0] ?? id;
      return entry(`${section}.example_switch`, `Example switch for ${CONFIG_SECTIONS[id]}`, "bool", false, false);
    }),
];

test.describe("light theme", () => {
  test.use({ colorScheme: "light" });

  test("the sidebar lists every pane the axe pass below covers", async ({ page, daemon }) => {
    daemon.config = EVERY_PANE;
    const settings = await openSettings(page);
    const names = await nav(settings).getByRole("button").evaluateAll((items) => items.map((item) => item.querySelector(".settings-nav-item-label")?.textContent ?? ""));
    expect(names.filter(Boolean)).toEqual(SETTINGS_PAGES.map((page) => page.label));
  });

  // One test per pane: a pass over all of them in one test took 43 s of WebKit's 60 s locally
  // and timed out on CI, where WebKit is slower; apart, each pane has the whole budget.
  for (const { label } of SETTINGS_PAGES) {
    test(`Settings → ${label} passes axe`, async ({ page, daemon, native, browserName }) => {
      daemon.config = EVERY_PANE;
      native.on("remote_profiles", () => ({
        ssh: false,
        profiles: [{ name: "example", target: { kind: "tls", url: "wss://example.test/rpc", pin: "sha256/example" }, credential: "remote.desktop.0123" }],
      }));
      const settings = await openSettings(page);
      await pane(settings, label).click();
      await expect(settings.getByRole("heading", { name: label, level: 2 })).toBeVisible();
      await expectAccessible(page, `settings light: ${label}`);
      if (label === "Agents and workflow") await shot(page, browserName, "agents-light");
    });
  }
});

const COAUTHORS = entry("harness.commit_coauthors", "Git commit coauthors", "enum", "models", "models", {
  options: ["models", "imperium", "off"],
  restart: true,
});

test("Settings saves Git commit coauthors through the user connection and restores the default on reset", async ({ page, daemon, native }) => {
  const { key, label: name } = COAUTHORS;
  daemon.config = [...ENTRIES, COAUTHORS];
  daemon.on("config.set", (params): ConfigSetResult => {
    if (!params || typeof params !== "object" || !("key" in params) || params.key !== key || !("value" in params)) {
      throw new Error("Unexpected settings write");
    }
    const saved: ConfigEntry = { ...COAUTHORS, value: params.value ?? COAUTHORS.default, source: params.value === null ? "default" : "user" };
    daemon.config = [...ENTRIES, saved];
    return { entry: saved, restart: saved.restart, overridden: false };
  });

  const settings = await openSettings(page);
  const agents = pane(settings, "Agents and workflow");
  await agents.click();
  const commits = settings.getByRole("region", { name: "Git commits", exact: true });
  const picker = commits.getByRole("combobox", { name, exact: true });
  const reset = commits.getByRole("button", { name: "Reset Git commit coauthors to its default" });
  await expect(commits.getByText("Needs restart", { exact: true })).toBeVisible();
  await expect(picker).toHaveText("Models used");
  await expect(reset).toHaveCount(0);
  expect(daemon.called("config.set")).toEqual([]);

  for (const selected of ["Imperium", "Off"]) {
    await choose(page, commits, name, selected);
    await expect(picker).toHaveText(selected);
    await expect(commits.getByText("Needs restart", { exact: true })).toBeVisible();
    await expect(settings.getByText("Restart to apply", { exact: true })).toBeVisible();
    await settings.getByRole("button", { name: "Close settings" }).click();
    await expect(settings).toHaveCount(0);
    await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
    await agents.click();
    await expect(picker).toHaveText(selected);
    await expect(reset).toBeVisible();
  }

  await reset.click();
  await expect(settings.getByText("Restart to apply", { exact: true })).toBeVisible();
  await expect(picker).toHaveText("Models used");
  await expect(reset).toHaveCount(0);
  const writes = [{ key, value: "imperium" }, { key, value: "off" }, { key, value: null }];
  expect(daemon.called("config.set")).toEqual(writes);
  expect(native.userCalls.filter((call) => call.method === "config.set").map((call) => call.params)).toEqual(writes);
});

test("an environment override keeps Git commit coauthors Off when the user saves Imperium", async ({ page, daemon, native }) => {
  const overridden: ConfigEntry = { ...COAUTHORS, value: "off", source: "env" };
  daemon.config = [...ENTRIES, overridden];
  daemon.on("config.set", (): ConfigSetResult => ({ entry: overridden, restart: overridden.restart, overridden: true }));

  const settings = await openSettings(page);
  await pane(settings, "Agents and workflow").click();
  const commits = settings.getByRole("region", { name: "Git commits", exact: true });
  const picker = commits.getByRole("combobox", { name: COAUTHORS.label, exact: true });
  await expect(picker).toHaveText("Off");
  await expect(commits.getByText("set by an environment variable", { exact: true })).toBeVisible();

  await choose(page, commits, COAUTHORS.label, "Imperium");
  await expect(settings.getByText(/Git commit coauthors is set by an environment variable, .*which wins over this change/)).toBeVisible();
  await expect(picker).toHaveText("Off");
  await expect(commits.getByRole("button", { name: "Reset Git commit coauthors to its default" })).toHaveCount(0);
  const writes = [{ key: COAUTHORS.key, value: "imperium" }];
  expect(daemon.called("config.set")).toEqual(writes);
  expect(native.userCalls.filter((call) => call.method === "config.set").map((call) => call.params)).toEqual(writes);
});

test("Code mode is a choice on the Agents pane: a change is saved and a missing worker is explained", async ({ page, daemon }) => {
  const reason = "Not available: the worker (imperium-script) is not installed beside the daemon.";
  let row = entry("harness.code_mode", "Code mode", "enum", "off", "off", { options: ["off", "on", "auto"], description: "Offer the agent run_script." });
  const saved: unknown[] = [];
  daemon.config = [row];
  daemon.on("config.set", (params) => {
    const { value } = params as { value: string };
    saved.push(params);
    row = { ...row, value, source: "user", description: value === "off" ? row.description : `Offer the agent run_script. ${reason}` };
    daemon.config = [row];
    return { entry: row, restart: false, overridden: false };
  });
  const settings = await openSettings(page);
  await pane(settings, "Agents and workflow").click();
  await expect(settings.getByText(reason)).toHaveCount(0);

  await choose(page, settings, "Code mode", /^On/);
  await expect.poll(() => saved).toEqual([{ key: "harness.code_mode", value: "on" }]);
  await expect(settings.getByRole("combobox", { name: "Code mode", exact: true })).toContainText("On");
  await expect(settings.getByText(reason)).toBeVisible();
});

test("Notifications, Panels, Editor, Mods, Speech and Worktrees are entries of their own", async ({ page, daemon }) => {
  daemon.config = EVERY_PANE;
  const settings = await openSettings(page);
  for (const label of ["Notifications", "Panels", "Editor", "Mods", "Speech", "Worktrees"]) {
    await pane(settings, label).click();
    await expect(settings.getByRole("heading", { name: label, level: 2 })).toBeVisible();
    await expect(settings.locator(".settings-part:visible")).toHaveCount(1);
  }
});

test("Models offers to open a runtime that is not installed", async ({ page, daemon }) => {
  daemon.config = [entry("runtime.vllm.extra_args", "Extra vLLM arguments", "string", "", "")];
  const settings = await openSettings(page);
  await expect(pane(settings, "vLLM")).toHaveCount(0);
  await pane(settings, "Models").click();
  await settings.getByRole("button", { name: "Open vLLM settings" }).click();
  await expect(settings.getByRole("heading", { name: "vLLM", level: 2 })).toBeVisible();
  await expect(settings.getByText("vLLM is not installed.")).toBeVisible();
});

for (const width of [600, 400]) {
  test(`at ${width} px the list of sections is used and closed by keyboard`, async ({ page, daemon }) => {
    daemon.config = EVERY_PANE;
    const settings = await openSettings(page);
    await page.setViewportSize({ width, height: 800 });
    await pane(settings, "General").focus();
    await page.keyboard.press("End");
    await expect(pane(settings, "Updates and about")).toBeFocused();
    await expect(pane(settings, "Updates and about")).toBeInViewport();
    await page.keyboard.press("Home");
    await expect(pane(settings, "General")).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(pane(settings, "Appearance")).toBeFocused();
    await page.keyboard.press("ArrowUp");
    await expect(pane(settings, "General")).toBeFocused();
    await expectAccessible(page, `settings at ${width} px`);
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);
  });
}

const channelEntry = () => entry("update.channel", "Update channel", "enum", "main", "main", { options: ["main", "experimental"] });

test.describe("in a browser", () => {
  test.use({ tauri: false });

  test("without the desktop updater the daemon's update channel row shows, once", async ({ page, daemon }) => {
    daemon.config = [channelEntry()];
    const settings = await openSettings(page);
    await pane(settings, "Updates and about").click();
    await expect(settings.getByText("Updates are available in the desktop app.")).toBeVisible();
    await expect(settings.getByRole("combobox", { name: "Update channel" })).toHaveCount(1);
    await settings.getByRole("searchbox", { name: "Search settings" }).fill("update.channel");
    await expect(settings.getByRole("combobox", { name: "Update channel" })).toHaveCount(1);
  });
});

test("with the desktop updater its control stands alone for the update channel, on the page and in search", async ({ page, daemon }) => {
  daemon.config = [channelEntry()];
  const settings = await openSettings(page);
  await pane(settings, "Updates and about").click();
  await expect(settings.getByRole("button", { name: "Check for updates", exact: true })).toBeVisible();
  await expect(settings.getByRole("combobox", { name: "Update channel" })).toHaveCount(1);
  await settings.getByRole("searchbox", { name: "Search settings" }).fill("update.channel");
  await expect(settings.getByRole("combobox", { name: "Update channel" })).toHaveCount(1);
});

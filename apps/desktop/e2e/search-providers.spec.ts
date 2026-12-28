// Settings → Web and search: only the providers in use show their keys, a value that is set stays
// with a way to remove it, and the fallback order is changed by keyboard.

import type { Locator, Page } from "@playwright/test";

import type { ConfigEntry, ConfigSetResult } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { choose, openApp } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

function entry(key: string, label: string, kind: ConfigEntry["kind"], value: unknown = null, fallback: unknown = null): ConfigEntry {
  return { key, section: key.split(".")[0], label, description: `${label}.`, kind, options: [], default: fallback, value, source: "default", restart: false };
}

const set = (value: unknown): Partial<ConfigEntry> => ({ value, source: "user" });

/** A new install's web settings, with `changes` by key. */
function settingsOf(changes: Record<string, Partial<ConfigEntry>> = {}): ConfigEntry[] {
  return [
    entry("web.enabled", "Web tools", "bool", true, true),
    { ...entry("web.search", "Web search provider", "enum", "local", "local"), options: ["none", "local", "searxng", "brave", "tavily", "kagi", "exa"] },
    entry("web.searxng_url", "SearXNG URL", "string"),
    entry("web.api_key", "Search API key", "secret_ref"),
    entry("web.search_fallback", "Search fallback providers", "string_list", [], []),
    entry("web.brave_key", "Brave Search API key", "secret_ref"),
    entry("web.tavily_key", "Tavily API key", "secret_ref"),
    entry("web.kagi_key", "Kagi API token", "secret_ref"),
    entry("web.exa_key", "Exa API key", "secret_ref"),
    entry("web.robots", "robots.txt", "string", "respect", "respect"),
    entry("web.browser", "Browser tools", "bool", false, false),
    entry("web.browser_path", "Browser path", "string"),
    entry("browser.cookies", "Browser cookies", "bool", false, false),
    entry("github.autofix.enabled", "Auto-fix", "bool", false, false),
  ].map((each) => ({ ...each, ...changes[each.key] }));
}

const ROWS = /API key|API token|SearXNG URL/;

async function openWeb(page: Page, daemon: FakeDaemon, changes: Record<string, Partial<ConfigEntry>> = {}): Promise<Locator> {
  daemon.config = settingsOf(changes);
  daemon.on("config.set", (params): ConfigSetResult => {
    const { key, value } = params as { key: string; value: unknown };
    const index = daemon.config.findIndex((each) => each.key === key);
    const next: ConfigEntry = { ...daemon.config[index], value: value ?? daemon.config[index].default, source: value === null ? "default" : "user" };
    daemon.config = daemon.config.map((each, at) => (at === index ? next : each));
    return { entry: next, restart: false, overridden: false };
  });
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Web and search" }).click();
  await expect(settings.getByRole("combobox", { name: "Web search provider", exact: true })).toBeVisible();
  return settings;
}

test("a new install shows the provider choice and local search, and no key or address", async ({ page, daemon }) => {
  daemon.on("local_search.status", () => ({
    state: "not_installed", selected: true, commit: null, previous: null, pinned: "a".repeat(40), update_available: false, offer: null, job: null,
    engines: [], problem: null, licence: "AGPL-3.0", source: "https://github.com/searxng/searxng",
  }));
  const settings = await openWeb(page, daemon);
  await expect(settings.getByRole("region", { name: "Local search", exact: true })).toBeVisible();
  await expect(settings.getByRole("textbox", { name: ROWS })).toHaveCount(0);
  await expectAccessible(page, "search-providers");
});

test("the chosen provider and an added fallback show their rows; removing the fallback keeps what was stored", async ({ page, daemon }) => {
  const settings = await openWeb(page, daemon);
  const rows = settings.getByRole("textbox", { name: ROWS });
  await choose(page, settings, "Web search provider", /^Brave/);
  await expect(rows).toHaveCount(1);
  await expect(settings.getByRole("textbox", { name: "Brave Search API key" })).toBeVisible();

  await choose(page, settings, "Add a fallback", "Tavily");
  await expect(rows).toHaveCount(2);
  await settings.getByRole("button", { name: "Remove fallback Tavily" }).click();
  await expect(rows).toHaveCount(1);

  await choose(page, settings, "Add a fallback", "Kagi");
  const kagi = settings.getByRole("textbox", { name: "Kagi API token" });
  await kagi.fill("my-kagi");
  await kagi.press("Enter");
  await expect(settings.getByRole("button", { name: "Remove Kagi API token" })).toBeVisible();
  await settings.getByRole("button", { name: "Remove fallback Kagi" }).click();
  await expect(settings.getByRole("region", { name: "Keys not in use" }).getByRole("textbox", { name: "Kagi API token" })).toHaveValue("my-kagi");
  expect(daemon.called<{ key: string }>("config.set").filter((call) => call.key === "web.kagi_key")).toEqual([{ key: "web.kagi_key", value: "my-kagi" }]);
});

test("a key that is set but not in use stays with its provider named, and Remove clears it", async ({ page, daemon }) => {
  const settings = await openWeb(page, daemon, { "web.tavily_key": set("my-tavily") });
  const unused = settings.getByRole("region", { name: "Keys not in use" });
  await expect(unused.getByRole("textbox", { name: "Tavily API key" })).toHaveValue("my-tavily");
  await expect(unused).toContainText("For Tavily, not in use now.");
  await unused.getByRole("button", { name: "Remove Tavily API key" }).click();
  await expect(settings.getByRole("textbox", { name: ROWS })).toHaveCount(0);
  expect(daemon.called("config.set")).toEqual([{ key: "web.tavily_key", value: null }]);
});

test("search finds a hidden key row, and Advanced holds the other web and browser settings", async ({ page, daemon }) => {
  const settings = await openWeb(page, daemon);
  for (const name of ["robots.txt", "Browser path", "Search API key"]) await expect(settings.getByRole("textbox", { name, exact: true })).toBeHidden();
  await settings.getByText("Advanced", { exact: true }).click();
  for (const name of ["robots.txt", "Browser path", "Search API key"]) await expect(settings.getByRole("textbox", { name, exact: true })).toBeVisible();
  await expect(settings.getByRole("switch", { name: "Browser cookies" })).toBeVisible();

  const search = settings.getByRole("searchbox", { name: "Search settings" });
  for (const query of ["tavily", "web.tavily_key"]) {
    await search.fill(query);
    await expect(settings.getByRole("textbox", { name: "Tavily API key" })).toBeVisible();
  }
});

test("GitHub is a section of its own, and the fallback order is changed by keyboard", async ({ page, daemon }) => {
  const settings = await openWeb(page, daemon, { "web.search_fallback": set(["brave", "tavily"]) });
  await expect(settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "GitHub", exact: true })).toBeVisible();
  await expect(settings.getByRole("switch", { name: "Auto-fix" })).toHaveCount(0);

  await settings.getByRole("button", { name: "Move Tavily earlier" }).focus();
  await page.keyboard.press("Enter");
  await expect(settings.getByRole("list", { name: "Search fallback providers" }).getByRole("listitem")).toHaveText(["Tavily", "Brave"]);
  // Tavily is first now, so the focus goes to its other direction.
  await expect(settings.getByRole("button", { name: "Move Tavily later" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(settings.getByRole("list", { name: "Search fallback providers" }).getByRole("listitem")).toHaveText(["Brave", "Tavily"]);
  await expect(settings.getByRole("button", { name: "Move Tavily earlier" })).toBeFocused();
  expect(daemon.called("config.set")).toEqual([
    { key: "web.search_fallback", value: ["tavily", "brave"] },
    { key: "web.search_fallback", value: ["brave", "tavily"] },
  ]);
});

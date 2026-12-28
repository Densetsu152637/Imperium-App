// Settings → Web and browser: the local search card in each of its states, against a scripted
// daemon. It downloads nothing by itself: only its button calls `local_search.install`, with the
// commit it shows.

import type { Locator, Page } from "@playwright/test";

import type { ConfigEntry, ConfigSetResult, LocalSearchJob, LocalSearchOffer, LocalSearchStatusResult } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { choose, openApp } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

const OLD = "a".repeat(40);
const PINNED = "b".repeat(40);

const OFFER: LocalSearchOffer = {
  commit: PINNED,
  downloads: [
    { what: "uv 0.9 (runs the install)", from: "github.com/astral-sh/uv", approx_mib: 20, sha256: "00ff".repeat(16) },
    { what: "Python packages (hash-locked wheels)", from: "pypi.org, files.pythonhosted.org", approx_mib: 60, sha256: null },
  ],
  disk_mib: 240,
  destination: "/data/runtimes/searxng",
  ignored_environment: ["UV_INDEX"],
};

const ENGINES: LocalSearchStatusResult["engines"] = ["duckduckgo", "google", "bing", "brave"].map((name) => ({ name, enabled: true, suspended: null, suspended_until_ms: null }));

const INSTALLED: LocalSearchStatusResult = {
  state: "running",
  selected: true,
  commit: PINNED,
  previous: null,
  pinned: PINNED,
  update_available: false,
  offer: null,
  job: null,
  engines: ENGINES,
  problem: null,
  licence: "AGPL-3.0",
  source: "https://github.com/searxng/searxng",
};
const MISSING: LocalSearchStatusResult = { ...INSTALLED, state: "not_installed", commit: null, offer: OFFER };

const job = (change: Partial<LocalSearchJob> = {}): LocalSearchJob => ({
  action: "install",
  commit: PINNED,
  state: "running",
  step: "Installing the locked packages",
  log: [],
  message: null,
  ...change,
});

const PROVIDER: ConfigEntry = {
  key: "web.search",
  section: "web",
  label: "Web search provider",
  description: "Provider behind web_search.",
  kind: "enum",
  options: ["none", "local", "brave"],
  default: "local",
  value: "local",
  source: "default",
  restart: false,
};

/** Opens the card of a daemon that answers `local_search.status` with what `now` returns. */
async function openCard(page: Page, daemon: FakeDaemon, now: () => LocalSearchStatusResult, provider = PROVIDER): Promise<Locator> {
  daemon.config = [provider];
  daemon.on("local_search.status", now);
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Web and search" }).click();
  return settings.getByRole("region", { name: "Local search", exact: true });
}

const changes = (daemon: FakeDaemon) => daemon.calls.filter((call) => call.method.startsWith("local_search.") && call.method !== "local_search.status");

test("not installed: every download and the licence are shown, and the button sends exactly the shown commit", async ({ page, daemon }) => {
  let status = MISSING;
  daemon.on("local_search.install", () => {
    status = { ...MISSING, job: job() };
    return status.job;
  });
  const card = await openCard(page, daemon, () => status);
  await expect(card).toContainText("not installed");
  await expect(card).toContainText("from your internet address");
  const offer = card.getByRole("group", { name: "Install local search" });
  await expect(offer).toContainText("licence AGPL-3.0, source at https://github.com/searxng/searxng");
  await expect(offer.getByRole("listitem")).toHaveCount(2);
  await expect(offer).toContainText("SHA-256 00ff");
  await expect(offer).toContainText("/data/runtimes/searxng");
  await expect(offer).toContainText("UV_INDEX");
  await expect(offer.getByText(PINNED)).toBeVisible();
  await expectAccessible(page, "settings: local search offer");
  expect(changes(daemon)).toEqual([]);

  // Installing, with its step, then installed.
  await offer.getByRole("button", { name: "Download and install" }).click();
  await expect(card.getByRole("progressbar", { name: "Installing local search" })).toBeVisible();
  await expect(card.getByText("Installing: Installing the locked packages…")).toBeVisible();
  await expect(offer).toHaveCount(0);
  expect(changes(daemon)).toEqual([{ method: "local_search.install", params: { commit: PINNED } }]);
  status = { ...INSTALLED, state: "stopped", job: job({ state: "done" }) };
  await expect(card).toContainText("ready");
  await expect(card.getByRole("progressbar")).toHaveCount(0);
});

test("a failed install says why with the end of its output, and can be started again", async ({ page, daemon }) => {
  const failed = job({ state: "failed", message: "the archive has another digest", log: ["line 1", "line 2"] });
  const card = await openCard(page, daemon, () => ({ ...MISSING, job: failed }));
  await expect(card.getByRole("alert")).toContainText("the archive has another digest");
  await expect(card.getByRole("region", { name: "The end of the install's output" })).toContainText("line 2");
  await expect(card.getByRole("button", { name: "Download and install" })).toBeEnabled();
});

test("running: the engines that are on, and removing asks first", async ({ page, daemon }) => {
  let status = INSTALLED;
  daemon.on("local_search.remove", () => (status = MISSING));
  const card = await openCard(page, daemon, () => status);
  await expect(card).toContainText("running");
  await expect(card).toContainText("duckduckgo, google, bing, brave");
  await expect(card.getByRole("button", { name: /Download/ })).toHaveCount(0);
  await card.getByRole("button", { name: "Remove local search" }).click();
  const question = page.getByRole("alertdialog", { name: "Remove local search?" });
  await expect(question).toContainText("Your search settings stay as they are");
  expect(changes(daemon)).toEqual([]);
  await question.getByRole("button", { name: "Remove", exact: true }).click();
  await expect(card).toContainText("not installed");
  expect(changes(daemon)).toEqual([{ method: "local_search.remove", params: {} }]);
});

test("engine suspended: which one, why and until when", async ({ page, daemon }) => {
  const engines = ENGINES.map((engine) => (engine.name === "google" ? { ...engine, suspended: "captcha" as const, suspended_until_ms: Date.UTC(2030, 0, 2, 12) } : engine));
  const card = await openCard(page, daemon, () => ({ ...INSTALLED, engines }));
  await expect(card).toContainText("engine paused");
  await expect(card).toContainText(/google is paused until .*2030.*: it asked for a CAPTCHA/);
  await expect(card).not.toContainText("bing is paused");
});

test("failed: the end of its log, and Try again switches to the same install", async ({ page, daemon }) => {
  let status: LocalSearchStatusResult = { ...INSTALLED, state: "failed", problem: "it exited with code 3: the engines are on fire" };
  daemon.on("local_search.use", () => (status = { ...INSTALLED, state: "stopped" }));
  const card = await openCard(page, daemon, () => status);
  await expect(card.getByRole("region", { name: "What local search said last" })).toContainText("the engines are on fire");
  await expectAccessible(page, "settings: local search failed");
  await card.getByRole("button", { name: "Try again" }).click();
  await expect(card).toContainText("ready");
  expect(changes(daemon)).toEqual([{ method: "local_search.use", params: { commit: PINNED } }]);
});

test("update available: the downloads of the new one, sent as an update", async ({ page, daemon }) => {
  daemon.on("local_search.update", () => job({ action: "update" }));
  const card = await openCard(page, daemon, () => ({ ...INSTALLED, commit: OLD, update_available: true, offer: OFFER }));
  const offer = card.getByRole("group", { name: "Update local search" });
  await expect(offer).toContainText("An update is available");
  await expect(offer).toContainText("kept to go back to");
  await offer.getByRole("button", { name: "Download and update" }).click();
  await expect.poll(() => changes(daemon)).toEqual([{ method: "local_search.update", params: { commit: PINNED } }]);
});

test("another provider: no offer; choosing local goes through the user's call and brings it", async ({ page, daemon }) => {
  let selected = false;
  daemon.on("config.set", (params): ConfigSetResult => {
    const { value } = params as { value: string };
    selected = value === "local";
    return { entry: { ...PROVIDER, value, source: "user" }, restart: false, overridden: false } as ConfigSetResult;
  });
  const card = await openCard(page, daemon, () => ({ ...MISSING, selected }), { ...PROVIDER, value: "brave", source: "user" });
  await expect(card).toContainText("your search provider is another one");
  await expect(card.getByRole("button", { name: /Download/ })).toHaveCount(0);

  await choose(page, page.getByRole("dialog", { name: "Settings" }), "Web search provider", /^local/i);
  await expect(card.getByRole("button", { name: "Download and install" })).toBeEnabled();
  expect(daemon.called("config.set")).toEqual([{ key: "web.search", value: "local" }]);
  expect(changes(daemon)).toEqual([]);
});

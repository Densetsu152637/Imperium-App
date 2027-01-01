// The journeys through the app's windows: J2 (a new environment), J10 (Settings) and J12
// (connectors and plugins).

import type { EnvironmentCreateParams } from "@imperium/protocol";

import { fakeConnectors, fakePlugins } from "../fake-data.ts";
import { expect } from "../fixtures.ts";
import { choose, openApp, panel, type Journey } from "./journey.ts";

/** J2. Create an environment, give it a folder and an icon. End: it is selected, its project says it has no sessions, and a session can be started. */
export const J2: Journey = {
  id: "J2",
  title: "create an environment with a folder and an icon",
  async run({ page, daemon, native }) {
    // The folder the user picks in the system's dialog.
    native.on("plugin:dialog|open", () => "/work/atlas");
    await openApp(page);
    const projects = panel(page, "Projects");
    await projects.getByRole("button", { name: "New environment" }).click();

    const dialog = page.getByRole("dialog", { name: "New environment" });
    await dialog.getByRole("textbox", { name: "Name" }).fill("Atlas");
    await dialog.getByRole("radiogroup", { name: "Icon" }).getByRole("radio", { name: "rocket" }).click();
    await expect(dialog.getByRole("radio", { name: "rocket" })).toBeChecked();
    await dialog.getByRole("button", { name: "Folders & runtime" }).click();
    await dialog.getByRole("button", { name: "Add folder" }).click();
    await expect(dialog.getByText("/work/atlas")).toBeVisible();
    await dialog.getByRole("button", { name: "Create", exact: true }).click();
    await expect(dialog).toHaveCount(0);

    const created = daemon.called<EnvironmentCreateParams>("environments.create");
    expect(created.map((call) => [call.name, call.icon, call.folders])).toEqual([["Atlas", "rocket", ["/work/atlas"]]]);
    // Listed and selected: new sessions start in it, and it has none yet.
    const list = projects.getByRole("list", { name: "Projects" });
    const row = list.getByRole("button", { name: "Atlas", exact: true });
    await expect(row).toHaveAttribute("aria-current", "true");
    const atlas = list.getByRole("listitem").filter({ has: page.getByRole("button", { name: "Atlas", exact: true }) });
    await expect(atlas.getByText("No sessions", { exact: true })).toBeVisible();
    await expect(projects.getByRole("button", { name: "New session" })).toBeEnabled();
    await expect(atlas.getByRole("button", { name: /Fix the parser/ })).toHaveCount(0);
  },
};

/**
 * J10. Settings: search for a setting, switch theme, transparency, accent and density, reload.
 * End: every choice persists and applies before first paint. There is no transparency setting
 * yet (UIX/1 adds it): a known gap.
 */
export const J10: Journey = {
  id: "J10",
  title: "settings: search, theme, accent, density, reload",
  async run({ page }) {
    await openApp(page);
    // Opened from the keyboard, so its button has focus in every browser (a click does not focus
    // a button in WebKit) and focus can be checked to return to it.
    const open = page.getByRole("banner").getByRole("button", { name: "Settings" });
    await open.press("Enter");
    const settings = page.getByRole("dialog", { name: "Settings" });

    // Search finds a setting by name, wherever its section is.
    const search = settings.getByRole("searchbox", { name: "Search settings" });
    await search.fill("accent");
    await expect(settings.getByRole("heading", { name: "Search" })).toBeVisible();
    const accent = settings.getByRole("radiogroup", { name: "Accent" });
    await accent.getByRole("radio", { name: "Violet" }).click();
    await expect(accent.getByRole("radio", { name: "Violet" })).toBeChecked();
    await search.fill("");

    await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
    await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
    await choose(page, settings, "Theme", "Light");
    await choose(page, settings, "Density", "Compact");
    await settings.getByRole("switch", { name: "Reduce motion" }).click();
    await expect(settings.getByRole("switch", { name: "Reduce motion" })).toBeChecked();
    // Transparency applies at once: the root says reduced, which the glass tokens key on.
    await choose(page, settings, "Transparency", "Reduced");
    await expect.poll(() => page.evaluate(() => document.documentElement.dataset.transparency)).toBe("reduced");
    // The theme applies at once: the page paints a light background (under forced colours the
    // system's colours replace the theme's, so there is nothing of the theme to see).
    const light = () =>
      page.evaluate(() => {
        if (matchMedia("(forced-colors: active)").matches) return true;
        const [r, g, b] = (getComputedStyle(document.body).backgroundColor.match(/\d+/g) ?? ["0", "0", "0"]).map(Number);
        return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255 > 0.8;
      });
    await expect.poll(light).toBe(true);
    await settings.getByRole("button", { name: "Close settings" }).click();
    await expect(settings).toHaveCount(0);
    await expect(open).toBeFocused();

    // Reload with the app's script held back: the light theme is painted before the app runs,
    // although the system asks for dark.
    let release = (): void => undefined;
    const held = new Promise<void>((resolve) => (release = resolve));
    await page.route(/\/assets\/.*\.js$/, async (route) => {
      await held;
      await route.continue();
    });
    await page.reload({ waitUntil: "commit" });
    await expect(page.getByRole("status", { name: "Loading Imperium" })).toBeVisible();
    // Polled: the body's background comes from the app's stylesheet, which may land after the loading screen shows.
    await expect.poll(light).toBe(true);
    release();
    await expect(page.getByRole("status", { name: "Loading Imperium" })).toHaveCount(0);

    // Every choice is still there.
    await open.click();
    await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
    await expect(settings.getByRole("combobox", { name: "Theme" })).toHaveText("Light");
    await expect(settings.getByRole("combobox", { name: "Density" })).toHaveText("Compact");
    await expect(settings.getByRole("combobox", { name: "Transparency" })).toHaveText("Reduced");
    await expect(accent.getByRole("radio", { name: "Violet" })).toBeChecked();
    await expect(settings.getByRole("switch", { name: "Reduce motion" })).toBeChecked();
    expect(await light()).toBe(true);
  },
};

/**
 * J12. Extensions: add a connector, sign in, turn it off; configure one stopped at its cap. J12b
 * is the plugin's half: they are two tests so that each stays well inside one test's time limit
 * on a slow WebKit runner.
 */
export const J12: Journey = {
  id: "J12",
  title: "add a connector, sign in, turn it off; configure a capped one",
  async run({ page, daemon, native }) {
    const connectors = fakeConnectors(daemon, (server) => (
      server.name === "capped"
        ? { state: "connected", tools: ["fixture"], error: null, checked_at: null, missing_secrets: [], sign_in: null }
        : server.status
    ));
    // The connectors view lists what plugins bring, too.
    fakePlugins(daemon);
    const opened: unknown[] = [];
    native.on("open_external", ({ url }) => void opened.push(url));
    await openApp(page);
    const header = page.getByRole("banner");

    // A connector from the directory.
    await header.getByRole("button", { name: "Extensions" }).click();
    const connectorsWindow = page.getByRole("dialog", { name: "Extensions" });
    await connectorsWindow.getByRole("tab", { name: "Browse" }).click();
    await connectorsWindow.getByRole("button", { name: "Add Tracker" }).click();
    await expect(connectorsWindow.getByRole("heading", { name: "Add Tracker" })).toBeVisible();
    await connectorsWindow.getByRole("button", { name: "Add connector" }).click();
    const server = connectorsWindow.getByRole("region", { name: "MCP servers" }).getByRole("listitem").filter({ hasText: "Tracker" });
    await expect(server.getByText("Needs sign-in")).toBeVisible();
    // Signing in opens the service's page in the user's own browser.
    await server.getByRole("button", { name: "Sign in" }).click();
    await expect(server.getByText(/^Connected/)).toBeVisible();
    expect(opened).toEqual(["https://tracker.test/oauth/authorize"]);
    const enabled = server.getByRole("switch", { name: "tracker enabled" });
    await enabled.click();
    await expect(enabled).not.toBeChecked();
    await expect.poll(() => connectors.servers.map((one) => [one.name, one.config.enabled])).toEqual([["tracker", false]]);
    await expect(connectorsWindow.getByRole("tab", { name: /^Installed/ })).toHaveText(/1/);
    await connectorsWindow.getByRole("button", { name: "Close extensions" }).click();
    await expect(connectorsWindow).toHaveCount(0);

    // A local connector stopped at its cap. Changing to HTTP explicitly clears the old caps.
    connectors.servers.push({
      name: "capped",
      config: {
        command: "fixture-server", args: [], env: {}, secret_env: {}, url: null, headers: {},
        bearer_secret: null, allow: [], enabled: true, timeout_s: null, catalog: null,
        limits: { memory_mb: 128 },
      },
      status: { state: "error", tools: [], error: "failed: memory limit", checked_at: null, missing_secrets: [], sign_in: null },
    });
    await header.getByRole("button", { name: "Extensions" }).click();
    const capped = connectorsWindow.getByRole("listitem").filter({ hasText: "capped" });
    await expect(capped.getByText("failed: memory limit")).toBeVisible();
    await capped.getByRole("button", { name: "More for capped" }).click();
    await page.getByRole("menuitem", { name: "Test connection" }).click();
    await expect(connectorsWindow.getByText("Connection test for capped succeeded.")).toBeVisible();
    await expect(capped.getByText("failed: memory limit")).toBeVisible();
    await capped.getByRole("button", { name: "More for capped" }).click();
    await page.getByText("Configure", { exact: true }).click();
    const type = connectorsWindow.getByRole("combobox", { name: "Type" });
    await expect(type).toHaveText("Local command");
    await type.click();
    await page.getByRole("option", { name: /Remote URL/ }).click();
    await expect(connectorsWindow.getByText("Saving a Remote URL removes the local process limits.")).toBeVisible();
    await connectorsWindow.getByPlaceholder("https://example.com/mcp").fill("https://fixture.test/mcp");
    await connectorsWindow.getByRole("button", { name: "Save", exact: true }).click();
    await expect.poll(() => connectors.servers.find((one) => one.name === "capped")?.config.limits).toBeNull();
    await connectorsWindow.getByRole("button", { name: "Close extensions" }).click();
  },
};

/** J12b. Extensions: install a plugin from a marketplace and approve it. End: it is listed as installed. */
export const J12b: Journey = {
  id: "J12b",
  title: "install and approve a plugin",
  async run({ page, daemon, native }) {
    // The window opens on Connectors, so that tab has an answer too.
    fakeConnectors(daemon, (server) => server.status);
    const plugins = fakePlugins(daemon);
    // The app's own dialog asks the user; the shell then installs the plugin and the daemon
    // records the approval.
    native.on("plugin_approve", ({ name }) => {
      plugins.install();
      plugins.approve(String(name));
      return { approved: true, kind: "counted", reason: null, cancelled: false, installed: true };
    });
    // Approvals do not count on Windows yet, and the app tells by the browser's name for itself:
    // the journey runs as on Linux, wherever the test does.
    await page.addInitScript(() => {
      Object.defineProperty(navigator, "userAgent", { get: () => "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko)" });
    });
    await openApp(page);
    const header = page.getByRole("banner");

    // A plugin from a marketplace: what it runs is shown before it is approved.
    await header.getByRole("button", { name: "Extensions" }).click();
    const pluginsWindow = page.getByRole("dialog", { name: "Extensions" });
    await pluginsWindow.getByRole("tab", { name: "Plugins" }).click();
    await pluginsWindow.getByRole("tab", { name: "Browse" }).click();
    await pluginsWindow.getByRole("button", { name: "changelog", exact: true }).click();
    await pluginsWindow.getByRole("button", { name: "Install…" }).click();
    await expect(pluginsWindow.getByRole("heading", { name: "Install changelog" })).toBeVisible();
    await expect(pluginsWindow.getByRole("region", { name: "Hooks" })).toContainText("node write-changelog.js");
    await pluginsWindow.getByRole("button", { name: "Approve and install" }).click();
    const installed = pluginsWindow.getByRole("tabpanel", { name: /^Installed/ });
    const plugin = installed.getByRole("listitem").filter({ hasText: "changelog" });
    await expect(plugin).toBeVisible();
    await expect(plugin.getByText("Withheld")).toHaveCount(0);
    expect(native.calls.filter((call) => call.command === "plugin_approve").map((call) => [call.args.name, call.args.action])).toEqual([
      ["changelog@house", "install"],
    ]);
    expect(plugins.installed.map((one) => [one.name, one.withheld])).toEqual([["changelog", false]]);
    await expect(pluginsWindow.getByRole("tab", { name: /^Installed/ })).toHaveText(/1/);
  },
};

/** J12c. Open the installed Skills inventory from the titlebar, and return focus to its control. */
export const J12c: Journey = {
  id: "J12c",
  title: "open installed skills from the title bar",
  async run({ page, daemon }) {
    daemon.on("mcp.list", () => ({ servers: [], plugins: [], skills: [], agents: [], problems: [] }));
    await openApp(page);
    const open = page.getByRole("banner").getByRole("button", { name: "Installed skills" });
    await open.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Installed skills" });
    await expect(dialog.getByRole("heading", { name: "Skills" })).toBeVisible();
    await expect(dialog.getByText(/No skills\./)).toBeVisible();
    await dialog.getByRole("button", { name: "Close installed skills" }).click();
    await expect(open).toBeFocused();
  },
};

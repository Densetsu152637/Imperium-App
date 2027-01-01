import type { McpListResult, ModListResult } from "@imperium/protocol";

import { expect, test } from "./fixtures.ts";
import { fakePlugins } from "./fake-data.ts";
import { openApp } from "./journeys/journey.ts";

test("the title bar opens each installed inventory and returns keyboard focus", async ({ page, daemon }) => {
  const plugins = fakePlugins(daemon);
  plugins.install();
  plugins.approve("changelog");
  plugins.installed = plugins.installed.map((plugin) => ({ ...plugin, enabled: false }));
  daemon.on("plugins.set_enabled", (params) => {
    const { name, enabled } = params as { name: string; enabled: boolean };
    plugins.installed = plugins.installed.map((plugin) => (plugin.name === name ? { ...plugin, enabled } : plugin));
    return { name, enabled, decided_by: "user", notes: [] };
  });
  daemon.on("mcp.list", (): McpListResult => ({
    servers: [],
    plugins: [],
    skills: [
      { name: "release-notes", description: "Write release notes", origin: "user", dir: "/config/skills/release-notes", installed_from: null, withheld_reason: null },
      { name: "agent-draft", description: "An agent-installed skill", origin: "user", dir: "/config/skills/agent-draft", installed_from: null, withheld_reason: "awaiting approval" },
    ],
    agents: [],
    user_file: "/config/imperium.toml",
    problems: [],
  }));
  daemon.on("mods.list", (): ModListResult => ({
    mods: [
      {
        id: "fixture-mod", name: "Fixture mod", version: "1.0.0", permissions: [], panels: [], bundled: false,
        source: "export default {};", installed_from: null, opt_in: true, modified: false, main_context: false,
        trusted: false, commands: [], sha256: null,
      },
      {
        id: "bundled-fixture", name: "Bundled fixture", version: "1.0.0", permissions: [], panels: [], bundled: true,
        source: "export default {};", installed_from: null, opt_in: true, modified: false, main_context: false,
        trusted: false, commands: [], sha256: null,
      },
    ],
    problems: [],
  }));
  await openApp(page);
  const banner = page.getByRole("banner");
  const skillsButton = banner.getByRole("button", { name: "Installed skills" });
  await skillsButton.press("Enter");
  const skills = page.getByRole("dialog", { name: "Installed skills" });
  await expect.poll(() => skills.evaluate((dialog) => dialog.contains(document.activeElement))).toBe(true);
  await expect(skills.getByRole("heading", { name: "Skills" })).toBeVisible();
  await expect(skills.getByText("release-notes", { exact: true })).toBeVisible();
  await expect(skills.getByText("agent-draft", { exact: true })).toBeVisible();
  await expect(skills.getByText("Withheld", { exact: true })).toBeVisible();
  await skills.press("Escape");
  await expect(skills).toHaveCount(0);
  await expect(skillsButton).toBeFocused();

  const pluginsButton = banner.getByRole("button", { name: "Installed plugins" });
  await pluginsButton.press("Enter");
  const pluginDialog = page.getByRole("dialog", { name: "Installed plugins" });
  await expect.poll(() => pluginDialog.evaluate((dialog) => dialog.contains(document.activeElement))).toBe(true);
  const plugin = pluginDialog.getByRole("listitem").filter({ hasText: "changelog" });
  await expect(plugin).toBeVisible();
  await expect(plugin.getByText("Off", { exact: true })).toBeVisible();
  await expect(plugin.getByText("approved", { exact: true })).toBeVisible();
  await expect(pluginDialog.getByRole("heading", { name: "Skills waiting for approval" })).toBeVisible();
  const pluginSwitch = plugin.getByRole("switch");
  await pluginSwitch.press("Space");
  await expect(pluginSwitch).toBeChecked();
  await pluginDialog.press("Escape");
  await expect(pluginsButton).toBeFocused();

  const modsButton = banner.getByRole("button", { name: "Installed mods" });
  await modsButton.press("Enter");
  const mods = page.getByRole("dialog", { name: "Installed mods" });
  await expect.poll(() => mods.evaluate((dialog) => dialog.contains(document.activeElement))).toBe(true);
  await expect(mods.getByText("Fixture mod", { exact: true })).toBeVisible();
  await expect(mods.getByText("bundled", { exact: true })).toBeVisible();
  await expect(mods.getByText("installed", { exact: true })).toBeVisible();
  const modSwitch = mods.getByRole("switch", { name: "Fixture mod" });
  await modSwitch.press("Space");
  await expect(modSwitch).toBeChecked();
  await mods.getByRole("button", { name: "Close installed mods" }).click();
  await expect(modsButton).toBeFocused();
});

test.describe("installed inventory controls at 400px", () => {
  test.use({ viewport: { width: 400, height: 800 } });

  test("keep titlebar controls reachable without horizontal overflow", async ({ page }) => {
    await page.addInitScript(() => {
      Object.defineProperty(window, "__IMPERIUM_WINDOW_FRAME__", { value: "windows" });
    });
    await openApp(page);
    const banner = page.getByRole("banner");
    for (const name of ["Installed skills", "Installed plugins", "Installed mods"]) {
      await expect(banner.getByRole("button", { name })).toBeVisible();
    }
    expect(await banner.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await expect(banner).toHaveAttribute("data-tauri-drag-region", "");
    for (const name of ["Installed skills", "Installed plugins", "Installed mods"]) {
      expect(await banner.getByRole("button", { name }).getAttribute("data-tauri-drag-region")).toBeNull();
    }
  });
});

test("an unavailable Skills inventory reports the failed read", async ({ page, daemon }) => {
  daemon.on("mcp.list", () => {
    throw new Error("Skills inventory is unavailable.");
  });
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Installed skills" }).press("Enter");
  const dialog = page.getByRole("dialog", { name: "Installed skills" });
  await expect(dialog.getByText("Skills inventory is unavailable.")).toBeVisible();
});

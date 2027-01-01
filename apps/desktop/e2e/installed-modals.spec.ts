import type { McpListResult, ModListResult } from "@imperium/protocol";

import { expect, test } from "./fixtures.ts";
import { fakePlugins } from "./fake-data.ts";
import { openApp } from "./journeys/journey.ts";

test("the title bar opens each installed inventory and returns keyboard focus", async ({ page, daemon }) => {
  const plugins = fakePlugins(daemon);
  plugins.install();
  daemon.on("mcp.list", (): McpListResult => ({
    servers: [],
    plugins: [],
    skills: [{ name: "release-notes", description: "Write release notes", origin: "user", dir: "/config/skills/release-notes", installed_from: null, withheld_reason: null }],
    agents: [],
    problems: [],
  }));
  daemon.on("mods.list", (): ModListResult => ({
    mods: [{
      id: "fixture-mod", name: "Fixture mod", version: "1.0.0", permissions: [], panels: [], bundled: false,
      source: "export default {};", installed_from: null, opt_in: false, modified: false, main_context: false,
      trusted: false, commands: [], sha256: null,
    }],
    problems: [],
  }));
  await openApp(page);
  const banner = page.getByRole("banner");
  const skillsButton = banner.getByRole("button", { name: "Installed skills" });
  await skillsButton.press("Enter");
  const skills = page.getByRole("dialog", { name: "Installed skills" });
  await expect(skills.getByRole("heading", { name: "Skills" })).toBeVisible();
  await expect(skills.getByText("release-notes", { exact: true })).toBeVisible();
  await skills.getByRole("button", { name: "Close installed skills" }).click();
  await expect(skills).toHaveCount(0);
  await expect(skillsButton).toBeFocused();

  const pluginsButton = banner.getByRole("button", { name: "Installed plugins" });
  await pluginsButton.press("Enter");
  const pluginDialog = page.getByRole("dialog", { name: "Installed plugins" });
  await expect(pluginDialog.getByText("changelog", { exact: true })).toBeVisible();
  await expect(pluginDialog.getByText("Off", { exact: true })).toBeVisible();
  await pluginDialog.getByRole("button", { name: "Close installed plugins" }).click();
  await expect(pluginsButton).toBeFocused();

  const modsButton = banner.getByRole("button", { name: "Installed mods" });
  await modsButton.press("Enter");
  const mods = page.getByRole("dialog", { name: "Installed mods" });
  await expect(mods.getByText("Fixture mod", { exact: true })).toBeVisible();
  await mods.getByRole("button", { name: "Close installed mods" }).click();
  await expect(modsButton).toBeFocused();
});

test.describe("installed inventory controls at 400px", () => {
  test.use({ viewport: { width: 400, height: 800 } });

  test("keep titlebar controls reachable without horizontal overflow", async ({ page }) => {
    await openApp(page);
    const banner = page.getByRole("banner");
    for (const name of ["Installed skills", "Installed plugins", "Installed mods"]) {
      await expect(banner.getByRole("button", { name })).toBeVisible();
    }
    expect(await banner.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  });
});

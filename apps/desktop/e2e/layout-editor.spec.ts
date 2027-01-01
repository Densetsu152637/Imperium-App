// Focused checks for restoring panels from the layout editor and keeping its controls in parity
// with the existing Settings panel switches.

import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

test.use({ store: { layout: { environment: "env-demo", session: "s1" } } });

test("keyboard restore keeps a panel in its saved column and matches Settings visibility", async ({ page }) => {
  await openApp(page);
  const edit = page.getByRole("banner").getByRole("button", { name: "Edit layout" });
  await edit.click();
  const editor = page.getByRole("region", { name: "Layout editor" });
  await expect(panel(page, "Session").getByRole("button", { name: "Remove Session from workspace" })).toHaveCount(0);
  const picker = editor.getByRole("button", { name: "Add or restore panel" });
  await picker.focus();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("menuitem", { name: "Restore Files" })).toBeFocused();
  await page.keyboard.press("Enter");

  const files = panel(page, "Files");
  await expect(files).toBeVisible();
  const savedLeft = (await files.boundingBox())?.x;
  const removeFiles = files.getByRole("button", { name: "Remove Files from workspace" });
  await removeFiles.focus();
  await page.keyboard.press("Enter");
  await expect(files).toHaveCount(0);
  await picker.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(files).toBeVisible();
  expect((await files.boundingBox())?.x).toBe(savedLeft);

  await editor.getByRole("button", { name: "Done" }).click();
  await page.keyboard.press("ControlOrMeta+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Panels" }).click();
  const filesSwitch = settings.getByRole("switch", { name: "Files" });
  await expect(filesSwitch).toBeChecked();
  await filesSwitch.press("Space");
  await expect(files).toHaveCount(0);
  await filesSwitch.press("Space");
  await expect(files).toBeVisible();
});

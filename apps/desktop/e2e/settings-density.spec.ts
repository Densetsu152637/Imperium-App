// Compact Settings rows, measured: one line for label and switch, Notifications without scrolling,
// controls under their labels in a narrow dialog, the whole description by "More", and the switch's
// click target.

import type { Locator, Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

test.use({ viewport: { width: 1280, height: 800 } });

async function openSettings(page: Page, pane: string): Promise<Locator> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: pane, exact: true }).click();
  await expect(settings.getByRole("heading", { name: pane, level: 2 })).toBeVisible();
  return settings;
}

const box = async (locator: Locator) => (await locator.boundingBox())!;
// `has` is looked up inside each row, so it starts at the page: one that starts at the dialog finds no row.
const rowOf = (settings: Locator, name: string) => settings.locator(".settings-row").filter({ has: settings.page().getByRole("switch", { name, exact: true }) });
const sideways = (settings: Locator) => settings.locator(".dialog-body").evaluate((body) => body.scrollWidth - body.clientWidth);

test("a switch is on its label's line and a row is at most 56 px", async ({ page }) => {
  const settings = await openSettings(page, "Notifications");
  const row = rowOf(settings, "Mark the window title");
  const label = await box(row.locator(".settings-row-label"));
  const control = await box(row.getByRole("switch"));
  expect(Math.abs(label.y + label.height / 2 - (control.y + control.height / 2))).toBeLessThanOrEqual(2);
  expect(control.x).toBeGreaterThan(label.x + label.width);
  expect((await box(row)).height).toBeLessThanOrEqual(56);
});

test("a switch row without a description is at most 36 px high", async ({ page }) => {
  const settings = await openSettings(page, "Notifications");
  const row = rowOf(settings, "Mark the window title");
  // The same row without its description, as a row that never had one is drawn.
  await row.evaluate((node) => {
    node.querySelector(".settings-row-description")?.remove();
    node.classList.remove("described");
  });
  expect((await box(row)).height).toBeLessThanOrEqual(36);
});

test("every switch of Notifications is in view without scrolling", async ({ page }) => {
  const settings = await openSettings(page, "Notifications");
  const switches = settings.getByRole("switch");
  await expect(switches).toHaveCount(11);
  for (const each of await switches.all()) await expect(each).toBeInViewport({ ratio: 1 });
  expect(await settings.locator(".dialog-body").evaluate((body) => body.scrollTop)).toBe(0);
});

test("a narrow dialog wraps each control under its label and never scrolls sideways", async ({ page, browserName }) => {
  // Windows WebKit can close the page when resized after a view transition.
  if (browserName === "webkit" && process.platform === "win32") await page.emulateMedia({ reducedMotion: "reduce" });
  const settings = await openSettings(page, "Notifications");
  await page.setViewportSize({ width: 320, height: 800 });
  const row = rowOf(settings, "Mark the window title");
  const label = await box(row.locator(".settings-row-label"));
  expect((await box(row.getByRole("switch"))).y).toBeGreaterThanOrEqual(label.y + label.height);
  expect(await sideways(settings)).toBeLessThanOrEqual(0);
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance", exact: true }).click();
  expect(await sideways(settings)).toBeLessThanOrEqual(0);
});

test("a cut description is read whole with More, by keyboard, and describes the control", async ({ page, browserName }) => {
  if (browserName === "webkit" && process.platform === "win32") await page.emulateMedia({ reducedMotion: "reduce" });
  const settings = await openSettings(page, "Appearance");
  const slider = settings.getByRole("slider", { name: "Window transparency" });
  await expect(slider).toHaveAccessibleDescription(/elsewhere the window stays solid\.$/);
  const row = settings.locator(".settings-row").filter({ has: page.getByRole("slider", { name: "Window transparency" }) });
  await page.setViewportSize({ width: 600, height: 800 });
  const more = row.getByRole("button", { name: "More" });
  await expect(more).toHaveAttribute("aria-expanded", "false");
  const before = (await box(row.locator(".settings-row-description"))).height;
  await more.press("Enter");
  await expect(row.getByRole("button", { name: "Less" })).toHaveAttribute("aria-expanded", "true");
  expect((await box(row.locator(".settings-row-description"))).height).toBeGreaterThan(before);
});

for (const [density, uiScale] of [["compact", 0.8], ["spacious", 1.5]] as const) {
  test.describe(`${density} at scale ${uiScale}`, () => {
    test.use({ store: { settings: { version: 1, tour: { outcome: "skipped", at: "2026-01-01T00:00:00.000Z" }, tipsSeen: [], density, uiScale } } });

    test("rows do not overlap and the switch can be hit across 24 px", async ({ page }) => {
      const settings = await openSettings(page, "Notifications");
      const rows = await settings.locator(".settings-row").all();
      let bottom = 0;
      for (const row of rows) {
        const { y, height } = await box(row);
        expect(y).toBeGreaterThanOrEqual(bottom - 0.5);
        bottom = y + height;
      }
      const control = settings.getByRole("switch", { name: "Mark the window title" });
      const { x, y, width, height } = await box(control);
      const centre = { x: x + width / 2, y: y + height / 2 };
      for (const offset of [-11.5, 11.5]) {
        // Polled: while the dialog's page fades in (a view transition), a point hits no element of the page.
        const hit = () => control.evaluate((node, point) => document.elementFromPoint(point.x, point.y) === node, { x: centre.x, y: centre.y + offset });
        await expect.poll(hit).toBe(true);
      }
      expect(await sideways(settings)).toBeLessThanOrEqual(0);
    });
  });
}

// The Models window: only the local models that are on stand on the left; the Local models page
// lists every one with its switch first.

import type { Page } from "@playwright/test";

import { fakeSwitchedModels } from "./fake-data.ts";
import { type FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

async function openModels(page: Page, daemon: FakeDaemon, disabled: string[], localOn = true) {
  const state = fakeSwitchedModels(daemon, ["tiny-a", "tiny-b"], disabled);
  state.localOn = localOn;
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
  const dialog = page.getByRole("dialog", { name: "Models" });
  return { state, dialog, nav: dialog.getByRole("navigation") };
}

test("a model that is off leaves the left list and stays on the page", async ({ page, daemon }) => {
  const { dialog, nav } = await openModels(page, daemon, ["tiny-b"]);
  await expect(nav.getByRole("button", { name: /tiny-a/ })).toBeVisible();
  await expect(nav.getByRole("button", { name: /tiny-b/ })).toHaveCount(0);
  await nav.getByRole("searchbox", { name: "Search models" }).fill("tiny");
  await expect(nav.getByRole("button", { name: /tiny-b/ })).toHaveCount(0);
  await expect(nav.getByRole("button", { name: "1 off, see Local models" })).toBeVisible();

  const b = dialog.getByRole("switch", { name: "tiny-b", exact: true });
  await expect(b).not.toBeChecked();
  await b.press("Space");
  await expect(b).toBeChecked();
  await expect(b).toBeFocused();
  await expect(nav.getByRole("button", { name: /tiny-b/ })).toBeVisible();
  await dialog.getByRole("switch", { name: "tiny-a", exact: true }).press("Space");
  await expect(nav.getByRole("button", { name: /tiny-a/ })).toHaveCount(0);
});

test("a model with unsaved edits stays on the left, marked off", async ({ page, daemon }) => {
  const { dialog, nav } = await openModels(page, daemon, []);
  await nav.getByRole("button", { name: /tiny-a/ }).click();
  await dialog.getByRole("textbox", { name: "Display name" }).fill("Mine");
  await nav.getByRole("button", { name: "Local models", exact: true }).click();
  await dialog.getByRole("switch", { name: "tiny-a", exact: true }).press("Space");
  const kept = nav.getByRole("button", { name: /tiny-a/ });
  await expect(kept).toContainText("off");
  await expect(kept).toContainText("edited");
});

test("at 600 px the page shows names and switches without a sideways scroll", async ({ page, daemon }) => {
  await page.setViewportSize({ width: 600, height: 800 });
  const { dialog } = await openModels(page, daemon, ["tiny-b"]);
  for (const name of ["tiny-a", "tiny-b"]) await expect(dialog.getByRole("switch", { name, exact: true })).toBeInViewport();
  const table = dialog.getByRole("table");
  expect(await table.evaluate((element) => element.getBoundingClientRect().right - element.closest("[role=dialog]")!.getBoundingClientRect().right)).toBeLessThanOrEqual(0);
});

test("an open model kept on the left while local models are off is marked off", async ({ page, daemon }) => {
  const { dialog, nav } = await openModels(page, daemon, [], false);
  await dialog.getByRole("button", { name: "Settings for tiny-a" }).click();
  await nav.getByRole("searchbox", { name: "Search models" }).fill("tiny");
  await expect(nav.getByRole("button", { name: /tiny-a/ })).toContainText("off");
});

test("a model whose only table row is off reads off on the page and on its own page", async ({ page, daemon }) => {
  fakeSwitchedModels(daemon, ["tiny-a"], [], ["tiny-a"]);
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
  const dialog = page.getByRole("dialog", { name: "Models" });
  await expect(dialog.getByRole("switch", { name: "tiny-a", exact: true })).not.toBeChecked();
  await dialog.getByRole("button", { name: "Settings for tiny-a" }).click();
  await expect(dialog.getByRole("switch", { name: /Use this model/ })).not.toBeChecked();
});

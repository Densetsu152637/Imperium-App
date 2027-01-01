// Colours (Settings → Appearance): Background and Accent are two rows of the same fifteen colours,
// each drawn as the theme in effect draws it. One background serves both themes, applies at once,
// is saved and remembered for the next first paint, and the accent still works on it.

import type { Locator, Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, store: { layout: LAYOUT } });

/** What the root wears and paints: the palette attributes, `--bg`, the accent, and the loading screen's background. */
const look = (page: Page) =>
  page.evaluate(() => {
    const root = document.documentElement;
    const style = getComputedStyle(root);
    return {
      theme: root.dataset.theme,
      dark: root.dataset.dark,
      light: root.dataset.light,
      bg: style.getPropertyValue("--bg").trim(),
      accent: style.getPropertyValue("--accent").trim(),
      bootBg: style.getPropertyValue("--boot-bg").trim(),
    };
  });

/** Opens Settings on Appearance. */
async function openAppearance(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).press("Enter");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
  await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
  return settings;
}

const names = (row: Locator) => row.getByRole("radio").evaluateAll((radios) => radios.map((radio) => radio.getAttribute("aria-label")));
/** What the swatches of a row are painted with. */
const paint = (row: Locator) => row.getByRole("radio").evaluateAll((radios) => radios.map((radio) => `${getComputedStyle(radio).backgroundImage} ${getComputedStyle(radio).backgroundColor}`));

test("both rows offer the same colours and follow the theme at once", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await openApp(page);
  const settings = await openAppearance(page);
  const background = settings.getByRole("radiogroup", { name: "Background" });
  const accent = settings.getByRole("radiogroup", { name: "Accent" });
  await expect(background.getByRole("radio")).toHaveCount(15);
  expect(await names(accent)).toEqual(await names(background));
  await expect(settings.getByText(/Dark palette|Light palette/)).toHaveCount(0);
  await expect(background.getByRole("radio", { name: "Blue" })).toBeChecked();

  const dark = { background: await paint(background), accent: await paint(accent) };
  expect(new Set(dark.background).size).toBe(15);
  // The system turns light while Theme is System: the swatches follow without a reload.
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(() => paint(background)).not.toEqual(dark.background);
  await expect.poll(() => paint(accent)).not.toEqual(dark.accent);
});

test("a background is chosen for both themes, survives a reload, and is what the first paint wears", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await openApp(page);
  expect(await look(page)).toMatchObject({ theme: "dark", dark: "blue", light: "blue", bg: "#040813" });

  const settings = await openAppearance(page);
  const background = settings.getByRole("radiogroup", { name: "Background" });
  await background.getByRole("radio", { name: "Orange" }).click();
  expect(await look(page)).toMatchObject({ dark: "orange", light: "orange", bg: "#0e0806" });
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(async () => (await look(page)).theme).toBe("light");
  // The same colour is ringed, and the page wears its other look; the white accent is its ink.
  await expect(background.getByRole("radio", { name: "Orange" })).toBeChecked();
  expect(await look(page)).toMatchObject({ bg: "#f8ede4", accent: "#4a2410" });

  await settings.getByRole("radiogroup", { name: "Accent" }).getByRole("radio", { name: "Cyan" }).click();
  expect(await look(page)).toMatchObject({ light: "orange", accent: "#0a7186" });

  for (const [scheme, bg] of [["light", "#f8ede4"], ["dark", "#0e0806"]] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.reload();
    await expect(page.getByRole("banner")).toBeVisible();
    // boot.css has the palette's background too, so the restart shows no other colour first.
    expect(await look(page)).toMatchObject({ theme: scheme, dark: "orange", light: "orange", bg, bootBg: bg });
  }
});

test("Red is distinct from Rose and its selected look survives the first paint in both themes", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await openApp(page);
  const settings = await openAppearance(page);
  const background = settings.getByRole("radiogroup", { name: "Background" });
  const labels = await names(background);
  const swatches = await paint(background);
  const rose = swatches[labels.indexOf("Rose")];
  const red = swatches[labels.indexOf("Red")];
  expect(red).not.toEqual(rose);
  await background.getByRole("radio", { name: "Red" }).click();
  expect(await look(page)).toMatchObject({ dark: "red", light: "red", bg: "#100708" });
  for (const [scheme, bg] of [["dark", "#100708"], ["light", "#faeded"]] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.reload();
    await expect(page.getByRole("banner")).toBeVisible();
    expect(await look(page)).toMatchObject({ dark: "red", light: "red", bg, bootBg: bg });
  }
});

test("a row is one tab stop, the arrows move and choose, and the chosen name is written beside it", async ({ page }) => {
  await openApp(page);
  const settings = await openAppearance(page);
  const background = settings.getByRole("radiogroup", { name: "Background" });
  const radio = (name: string) => background.getByRole("radio", { name, exact: true });
  await expect(background.locator('[tabindex="0"]')).toHaveCount(1);
  await radio("Blue").focus();
  await page.keyboard.press("ArrowRight");
  await expect(radio("Sky")).toBeChecked();
  await expect(radio("Sky")).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(radio("White")).toBeChecked();
  await page.keyboard.press("End");
  await expect(radio("Red")).toBeFocused();
  await page.keyboard.press("Home");
  await expect(radio("White")).toBeChecked();
  await expect(background.locator("xpath=following-sibling::span")).toHaveText("White");
});

test("at 320 px the swatches wrap without a sideways scroll", async ({ page }) => {
  // Playwright's WebKit on Windows crashes on a resize that follows a view transition (opening
  // Settings is one). The layout is what is tested, so no motion.
  await page.emulateMedia({ reducedMotion: "reduce" });
  await openApp(page);
  const settings = await openAppearance(page);
  await page.setViewportSize({ width: 320, height: 800 });
  for (const name of ["Background", "Accent"]) {
    const row = settings.getByRole("radiogroup", { name });
    await row.scrollIntoViewIfNeeded();
    expect(await row.evaluate((element) => element.scrollWidth <= element.clientWidth && element.getBoundingClientRect().right <= window.innerWidth)).toBe(true);
  }
});

test("search draws Background and Accent as the same colour rows as Appearance", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await openApp(page);
  const settings = await openAppearance(page);
  const row = (name: string) => settings.getByRole("radiogroup", { name, exact: true });
  const onPage = { background: await paint(row("Background")), accent: await paint(row("Accent")) };
  const search = settings.getByRole("searchbox", { name: "Search settings" });

  await search.fill("background");
  await expect(row("Background").getByRole("radio")).toHaveCount(15);
  expect(await paint(row("Background"))).toEqual(onPage.background);
  await expect(row("Background").locator('[tabindex="0"]')).toHaveCount(1);
  await row("Background").getByRole("radio", { name: "Blue", exact: true }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(row("Background").getByRole("radio", { name: "Sky", exact: true })).toBeChecked();
  expect(await look(page)).toMatchObject({ dark: "sky", light: "sky" });

  await search.fill("");
  await row("Background").getByRole("radio", { name: "Blue", exact: true }).click();
  await search.fill("accent");
  expect(await paint(row("Accent"))).toEqual(onPage.accent);
});

test("a swatch and an unchanged row say their words in a tooltip, not a native title", async ({ page }) => {
  await openApp(page);
  const settings = await openAppearance(page);
  const accent = settings.getByRole("radiogroup", { name: "Accent" });
  await expect(settings.locator(".settings-row-control[title], .swatch[title]")).toHaveCount(0);
  // By the keys, out and back, so that the focus is one the keyboard moved. The swatch's own name
  // wins over the row's default, which is around it.
  await accent.locator('[tabindex="0"]').focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowLeft");
  await expect(page.getByRole("tooltip")).toHaveText((await accent.locator('[tabindex="0"]').getAttribute("aria-label")) ?? "");
  // The row's default is reached by resting beside the swatches.
  const control = accent.locator("xpath=ancestor::div[contains(@class, 'settings-row-control')]");
  await control.locator(".colour-row-name").hover();
  await expect(page.getByRole("tooltip")).toContainText("Default: ");
});

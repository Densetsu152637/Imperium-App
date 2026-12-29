// The backdrop as one picture (src/app/backdrop). The window paints a small picture of its
// gradient stack, stretched, and then one with a pixel for every device pixel, drawn in a
// worker where the engine can. Each looks as the stylesheet's gradients do, in every palette of
// both themes at one, one and a half and two device pixels per CSS pixel, and over native
// glass; the picture follows the palette and the window's size, and a flat backdrop has none.
// `BACKDROP_PRINT=1` prints each measurement.

import type { Page, TestInfo } from "@playwright/test";

import { fullSize, imageSize } from "../src/app/backdrop/picture.ts";
import { DARK_PALETTES, LIGHT_PALETTES } from "../src/settings/palettes.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", store: { layout: LAYOUT } });

type Kind = "small" | "full";

/**
 * How far a picture may be from the gradients, in steps of 255 of one colour channel: the
 * largest step of any pixel, and the mean of every pixel's largest. Both are drawn by the same
 * engine, layer over layer in eight bits, so the full picture differs by rounding only; the
 * small one is stretched as well, which the smooth backdrop hides. Over native glass a picture
 * is see-through: it is kept with its alpha multiplied in and divided out again in the PNG,
 * which costs a step more. The measurements are in docs/07-desktop-ui.md (Theming).
 */
const LIMITS = {
  full: { opaque: { step: 6, mean: 0.75 }, native: { step: 6, mean: 1.5 } },
  small: { opaque: { step: 8, mean: 1.25 }, native: { step: 8, mean: 1.75 } },
} as const;

const LOOKS = [
  ...Object.keys(DARK_PALETTES).map((palette) => ({ theme: "dark", palette })),
  ...Object.keys(LIGHT_PALETTES).map((palette) => ({ theme: "light", palette })),
] as const;

/** Only the backdrop: everything the window draws over it is hidden. */
const BARE = ".app > * { visibility: hidden !important; }";
/** The stylesheet's gradients again, over the inline picture. */
const GRADIENTS = ".app { background-image: var(--backdrop) !important; }";

const app = (page: Page) => page.locator(".app");

/** Whether this engine draws the full picture: it needs a canvas in a worker. */
const drawsFull = (page: Page) => page.evaluate(() => typeof OffscreenCanvas === "function" && typeof Worker === "function");

/** Takes the worker's canvas away before the app starts, so the window keeps the small picture, as an engine without one does. */
const keepSmall = (page: Page) => page.addInitScript(() => Reflect.deleteProperty(window, "OffscreenCanvas"));

/** Records on the test which picture its window painted, so a run shows the path each engine took. */
const tagPath = (testInfo: TestInfo, kind: Kind) => testInfo.annotations.push({ type: "backdrop path", description: `${testInfo.project.name}: ${kind} picture` });

/** Opens the app to paint the given kind of picture; skips the test where the engine has no full one. */
async function openFor(page: Page, kind: Kind, testInfo: TestInfo): Promise<void> {
  if (kind === "small") await keepSmall(page);
  await openApp(page);
  test.skip(kind === "full" && !(await drawsFull(page)), "this engine has no canvas in a worker: the window keeps the small picture");
  tagPath(testInfo, kind);
}

/** Opens the app as it ships and waits for the best picture the engine paints; returns which. */
async function openAsShipped(page: Page, testInfo: TestInfo): Promise<Kind> {
  await openApp(page);
  const kind: Kind = (await drawsFull(page)) ? "full" : "small";
  tagPath(testInfo, kind);
  await pictured(page, kind);
  return kind;
}

/** Waits for the picture of the look the root wears now, painted alone. */
const pictured = (page: Page, kind: Kind) => expect(app(page)).toHaveAttribute("data-backdrop", kind);

/** Two drawn frames: the window has noticed a change of the root by then, and dropped a picture of the old look. */
const noticed = (page: Page) => page.evaluate(() => new Promise<void>((drawn) => requestAnimationFrame(() => requestAnimationFrame(() => drawn()))));

/** Sets the theme and its palette as Settings does: attributes of the root. */
async function wear(page: Page, theme: string, palette: string): Promise<void> {
  await page.evaluate(
    ([theme, palette]) => {
      const root = document.documentElement;
      root.dataset.theme = theme;
      root.dataset[theme === "light" ? "light" : "dark"] = palette;
    },
    [theme, palette] as const,
  );
  await noticed(page);
}

/** The largest difference of any channel of any pixel, and the mean of every pixel's largest; decoded by the page. */
const difference = (page: Page, a: Buffer, b: Buffer) =>
  page.evaluate(
    async ([first, second]) => {
      const pixels = async (base64: string) => {
        const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${base64}`)).blob());
        const canvas = Object.assign(document.createElement("canvas"), { width: bitmap.width, height: bitmap.height });
        const ctx = canvas.getContext("2d")!;
        ctx.drawImage(bitmap, 0, 0);
        return ctx.getImageData(0, 0, bitmap.width, bitmap.height);
      };
      const [one, two] = [await pixels(first), await pixels(second)];
      let max = 0;
      let sum = 0;
      for (let index = 0; index < one.data.length; index += 4) {
        const worst = Math.max(
          Math.abs(one.data[index]! - two.data[index]!),
          Math.abs(one.data[index + 1]! - two.data[index + 1]!),
          Math.abs(one.data[index + 2]! - two.data[index + 2]!),
          Math.abs(one.data[index + 3]! - two.data[index + 3]!),
        );
        sum += worst;
        max = Math.max(max, worst);
      }
      return { width: one.width, height: one.height, same: one.width === two.width && one.height === two.height, max, mean: sum / (one.width * one.height) };
    },
    [a.toString("base64"), b.toString("base64")] as const,
  );

/** Compares the window painted with the picture and with the gradients, records the measurement, and holds it to the limit. */
async function expectParity(page: Page, testInfo: TestInfo, what: string, limit: { step: number; mean: number }): Promise<void> {
  const picture = await page.screenshot();
  const style = await page.addStyleTag({ content: GRADIENTS });
  const gradients = await page.screenshot();
  await style.evaluate((element) => (element as Element).remove());
  const { same, max, mean } = await difference(page, picture, gradients);
  const measured = `${what}: at most ${max} of 255, mean ${mean.toFixed(3)}`;
  testInfo.annotations.push({ type: "backdrop parity", description: measured });
  if (process.env.BACKDROP_PRINT) console.log("PARITY", testInfo.project.name, measured);
  expect(same, `${what}: the two screenshots are the same size`).toBe(true);
  expect(max, `${what}: the largest step from the gradients`).toBeLessThanOrEqual(limit.step);
  expect(mean, `${what}: the mean step from the gradients`).toBeLessThanOrEqual(limit.mean);
}

for (const kind of ["full", "small"] as const) {
  for (const deviceScaleFactor of [1, 1.5, 2]) {
    test.describe(`the ${kind} picture at ${deviceScaleFactor} device pixels per pixel`, () => {
      test.use({ deviceScaleFactor });

      // At 2× the full-resolution worker and screenshot comparison can exhaust a test's budget.
      const size = kind === "full" && deviceScaleFactor === 2 ? 4 : 7;
      const groups = Array.from({ length: Math.ceil(LOOKS.length / size) }, (_, index) => LOOKS.slice(index * size, (index + 1) * size));
      for (const [index, looks] of groups.entries()) {
        test(`matches the gradients in every palette of both themes (${index + 1} of ${groups.length})`, async ({ page }, testInfo) => {
          await openFor(page, kind, testInfo);
          await page.addStyleTag({ content: BARE });
          for (const { theme, palette } of looks) {
            await wear(page, theme, palette);
            await pictured(page, kind);
            await expectParity(page, testInfo, `${kind} @${deviceScaleFactor} ${theme} ${palette}`, LIMITS[kind].opaque);
          }
        });
      }

      for (const through of ["0.5", "1"]) {
        test(`matches the gradients over native glass with the ground thinned by ${through}`, async ({ page }, testInfo) => {
          await openFor(page, kind, testInfo);
          await page.addStyleTag({ content: BARE });
          await pictured(page, kind);
          // What Settings writes once the shell says the window is native glass (settings.ts, paintGlass).
          await page.evaluate((through) => {
            document.documentElement.dataset.native = "on";
            document.documentElement.style.setProperty("--window-t", through);
          }, through);
          await noticed(page);
          await pictured(page, kind);
          await expectParity(page, testInfo, `${kind} @${deviceScaleFactor} native glass ${through}`, LIMITS[kind].native);
        });
      }

      test("is one image of its size, and a resize draws it again", async ({ page }, testInfo) => {
        await openFor(page, kind, testInfo);
        await pictured(page, kind);
        // While a new picture settles in it is painted over the old one: two images, so not yet the one.
        const painted = () =>
          app(page).evaluate(async (element) => {
            const urls = [...element.style.backgroundImage.matchAll(/url\("([^"]*)"\)/g)].map((match) => match[1] ?? "");
            const image = new Image();
            image.src = urls[0] ?? "";
            await image.decode().catch(() => undefined);
            return {
              kind: element.dataset.backdrop,
              images: urls.length,
              width: image.naturalWidth,
              height: image.naturalHeight,
              layers: getComputedStyle(element).backgroundImage.split("gradient(").length - 1,
            };
          });
        const sized = (width: number, height: number) => ({ kind, images: 1, ...(kind === "full" ? fullSize : imageSize)(width, height, deviceScaleFactor), layers: 0 });
        // Polled: a box that settled late is drawn again while `data-backdrop` still names the kind.
        await expect.poll(painted).toEqual(sized(1440, 900));
        await page.setViewportSize({ width: 1024, height: 700 });
        await expect.poll(painted).toEqual(sized(1024, 700));
      });
    });
  }
}

test("a flat backdrop has no picture, and glass draws one again", async ({ page }, testInfo) => {
  const kind = await openAsShipped(page, testInfo);
  await page.evaluate(() => (document.documentElement.dataset.transparency = "reduced"));
  await expect(app(page)).not.toHaveAttribute("data-backdrop");
  expect(await app(page).evaluate((element) => [element.style.backgroundImage, getComputedStyle(element).backgroundImage])).toEqual(["", "none"]);
  await page.evaluate(() => (document.documentElement.dataset.transparency = "glass"));
  await noticed(page);
  await pictured(page, kind);
});

test("forced colours drop the picture: the system's colours are not painted over", async ({ page, browserName }, testInfo) => {
  test.skip(browserName !== "chromium", "only Chromium emulates forced colours");
  const kind = await openAsShipped(page, testInfo);
  await page.emulateMedia({ forcedColors: "active" });
  await expect(app(page)).not.toHaveAttribute("data-backdrop");
  expect(await app(page).evaluate((element) => [element.style.backgroundImage, getComputedStyle(element).backgroundImage])).toEqual(["", "none"]);
  await page.emulateMedia({ forcedColors: "none" });
  await noticed(page);
  await pictured(page, kind);
});

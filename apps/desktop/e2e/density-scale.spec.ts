// J17. The two ends of interface size and density: 200 % with compact spacing, where the least
// fits, and 75 % with spacious spacing, where the smallest controls get the widest gaps. Nothing
// may be clipped or lie over anything else, in the main window, the command palette, Settings and
// the Extensions window, at the plan's three window sizes.

import type { Locator, Page } from "@playwright/test";

import { expect, LAYOUT, SETTINGS, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";
import { matrixFolder, SIZES } from "./matrix.ts";

const ENDS = [
  { uiScale: 2, density: "compact" },
  { uiScale: 0.75, density: "spacious" },
] as const;

/**
 * What is cut off or covered under `scope`: a control past a box that clips and cannot be
 * scrolled, a control that another element lies over, and text cut without an ellipsis.
 */
function misfits(scope: Locator): Promise<string[]> {
  return scope.evaluate((root) => {
    // Sub-pixel layout differs between engines.
    const near = 1.5;
    const found: string[] = [];
    const controls = 'button, a[href], input:not([type="hidden"]), select, textarea, [role="combobox"], [role="switch"], [role="tab"]';
    const name = (element: Element) =>
      `${element.tagName.toLowerCase()}.${element.getAttribute("class") ?? ""} "${(element.getAttribute("aria-label") ?? element.textContent ?? "").trim().slice(0, 40)}"`;
    // Hidden from the eye on purpose, as `.visually-hidden` is (the session pane's header until it has focus).
    const hiddenByClip = (element: Element): boolean =>
      getComputedStyle(element).clipPath === "inset(50%)" || (element.parentElement !== null && hiddenByClip(element.parentElement));
    const shown = (element: Element) =>
      element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) && !element.closest(".visually-hidden, [inert]") && !hiddenByClip(element);
    /** The part of `element`'s box that is on screen, having noted a cut nothing can scroll back. */
    const visible = (element: Element) => {
      const box = element.getBoundingClientRect();
      const part = { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
      // What must be in view on each axis: the element itself, and past a box that scrolls it,
      // that box's own frame, since the element can be scrolled to anywhere inside it.
      const need = { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
      for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        const style = getComputedStyle(parent);
        const frame = parent.getBoundingClientRect();
        for (const [axis, from, to, overflow] of [["x", "left", "right", style.overflowX], ["y", "top", "bottom", style.overflowY]] as const) {
          if (overflow === "visible" || parent === document.body || parent === document.documentElement) continue;
          const cut = need[from] < frame[from] - near || need[to] > frame[to] + near;
          // Whole or absent: an empty panel's wrapping column moves what does not fit whole to a
          // second column, wholly outside the clip (shell/columns.css).
          const leftOut = style.flexWrap === "wrap" && style.flexDirection === "column" && need.left >= frame.right - near;
          if (leftOut) return { box, part: { left: 0, top: 0, right: 0, bottom: 0 } };
          if ((overflow === "hidden" || overflow === "clip") && cut && style.textOverflow !== "ellipsis") {
            found.push(`cut (${axis}) by ${name(parent).slice(0, 60)}: ${name(element)}`);
          }
          if (overflow === "auto" || overflow === "scroll") {
            need[from] = frame[from];
            need[to] = frame[to];
          }
          part[from] = Math.max(part[from], frame[from]);
          part[to] = Math.min(part[to], frame[to]);
        }
      }
      if (need.left < -near || need.right > innerWidth + near) found.push(`past the window's side: ${name(element)}`);
      if (need.top < -near || need.bottom > innerHeight + near) found.push(`past the window's end: ${name(element)}`);
      part.left = Math.max(part.left, 0);
      part.top = Math.max(part.top, 0);
      part.right = Math.min(part.right, innerWidth);
      part.bottom = Math.min(part.bottom, innerHeight);
      return { box, part };
    };

    for (const control of root.querySelectorAll(controls)) {
      if (!shown(control)) continue;
      const { box, part } = visible(control);
      if (box.width < 2 || box.height < 2) continue;
      // Only a control that is wholly on screen can be asked what lies over its middle.
      if (part.right - part.left < box.width - near || part.bottom - part.top < box.height - near) continue;
      const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
      const own = hit && (control.contains(hit) || hit.closest("label")?.contains(control));
      if (hit && !own) found.push(`covered by ${name(hit).slice(0, 60)}: ${name(control)}`);
    }

    for (const element of root.querySelectorAll<HTMLElement>("*")) {
      if (!shown(element) || element.clientWidth < 2) continue;
      if (![...element.childNodes].some((node) => node.nodeType === Node.TEXT_NODE && node.textContent?.trim())) continue;
      const style = getComputedStyle(element);
      const clips = (overflow: string) => overflow === "hidden" || overflow === "clip";
      const clamped = style.getPropertyValue("-webkit-line-clamp") !== "none";
      if (clips(style.overflowX) && style.textOverflow !== "ellipsis" && !clamped && element.scrollWidth > element.clientWidth + near) {
        found.push(`text cut at the side: ${name(element)}`);
      }
      if (clips(style.overflowY) && !clamped && element.scrollHeight > element.clientHeight + near) found.push(`text cut below: ${name(element)}`);
    }
    return [...new Set(found)];
  });
}

/** Saves the surface and checks it: its misfits are listed by name. */
async function expectFits(page: Page, scope: Locator, path: string): Promise<void> {
  await page.screenshot({ path: `${path}.png`, animations: "disabled", caret: "hide", scale: "css" });
  await expect.poll(() => misfits(scope), { message: path, timeout: 5_000 }).toEqual([]);
}

for (const end of ENDS) {
  test.describe(`J17 at ${end.uiScale * 100} % ${end.density}`, () => {
    test.use({ store: { settings: { ...SETTINGS, ...end } }, colorScheme: "dark" });

    for (const size of SIZES) {
      test(`J17: nothing is clipped or overlaps at ${size.width}x${size.height}`, async ({ page, daemon: _daemon }, testInfo) => {
        const folder = matrixFolder(testInfo, `J17-${end.uiScale * 100}-${end.density}`);
        const shot = (surface: string) => `${folder}/${surface}-${size.width}x${size.height}`;
        await page.setViewportSize(size);
        await openApp(page);
        const root = page.locator("html");
        await expect.poll(() => root.evaluate((element) => element.style.getPropertyValue("--ui-scale"))).toBe(String(end.uiScale));
        const body = page.locator("body");
        await expectFits(page, body, shot("main"));

        const banner = page.getByRole("banner");
        await page.keyboard.press("Control+k");
        const palette = page.getByRole("dialog", { name: "Command palette" });
        await expect(palette).toBeVisible();
        await expectFits(page, palette, shot("palette"));
        await page.keyboard.press("Escape");
        await expect(palette).toHaveCount(0);

        await banner.getByRole("button", { name: "Settings" }).click();
        const settings = page.getByRole("dialog", { name: "Settings" });
        await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
        await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
        await expectFits(page, settings, shot("settings"));
        await settings.getByRole("button", { name: "Close settings" }).click();
        await expect(settings).toHaveCount(0);

        await banner.getByRole("button", { name: "Extensions" }).click();
        const extensions = page.getByRole("dialog", { name: "Extensions" });
        await expect(extensions.getByRole("tab", { name: "Browse" })).toBeVisible();
        await expectFits(page, extensions, shot("extensions"));
      });
    }
  });
}

test.describe("app-wide interface scale keys", () => {
  test.use({ store: { settings: { ...SETTINGS, uiScale: 1 } } });

  for (const width of [390, 560, 900, 1440]) {
    test(`grow, shrink, reset, and preserve layout at ${width}px`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 800 });
      await openApp(page);
      const scale = () => page.locator("html").evaluate((root) => root.style.getPropertyValue("--ui-scale"));
      const banner = page.getByRole("banner");
      await expect(banner).toBeVisible();
      await expect(banner.getByRole("button", { name: "Settings" })).toBeVisible();
      await expect.poll(scale).toBe("1");

      await page.keyboard.press("Control+Shift+Equal");
      await expect.poll(scale).toBe("1.05");
      await page.keyboard.press("Control+Minus");
      await expect.poll(scale).toBe("1");
      await page.keyboard.press("Control+Shift+Equal");
      await page.keyboard.press("Control+Shift+Equal");
      await expect.poll(scale).toBe("1.1");
      const folder = matrixFolder(testInfo, `PANELS-RESIZE-${width}`);
      await expectFits(page, page.locator("body"), `${folder}/main-${width}x800-scale-110`);

      await page.reload();
      await expect(page.getByRole("banner")).toBeVisible();
      await expect.poll(scale).toBe("1.1");
      await page.keyboard.press("Control+0");
      await expect.poll(scale).toBe("1");
    });
  }
});

test.describe("interface scale follows a detached panel", () => {
  test.use({ tauri: false, store: { layout: LAYOUT, settings: { ...SETTINGS, uiScale: 1 } } });

  test("a detached window updates the main window and reset is shared", async ({ page }) => {
    await page.setViewportSize({ width: 900, height: 800 });
    await openApp(page);
    const mainScale = () => page.locator("html").evaluate((root) => root.style.getPropertyValue("--ui-scale"));
    await page.keyboard.press("Control+k");
    const palette = page.getByRole("dialog", { name: "Command palette" });
    await palette.getByRole("combobox", { name: "Search commands" }).fill("Detach Projects");
    const detach = palette.getByRole("option").filter({ hasText: "Detach Projects" });
    await expect(detach).toBeVisible();
    const popupPromise = page.waitForEvent("popup");
    await detach.click();
    const popup = await popupPromise;
    const projects = popup.getByRole("region", { name: "Projects" });
    await expect(projects).toBeVisible();
    const detachedScale = () => popup.locator("html").evaluate((root) => root.style.getPropertyValue("--ui-scale"));
    await expect.poll(detachedScale).toBe("1");

    await popup.keyboard.press("Control+Shift+Equal");
    await expect.poll(detachedScale).toBe("1.05");
    await expect.poll(mainScale).toBe("1.05");
    await page.keyboard.press("Control+0");
    await expect.poll(detachedScale).toBe("1");
    await expect.poll(mainScale).toBe("1");
  });
});

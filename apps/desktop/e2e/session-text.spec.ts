// Reading defaults, reset and selected transcript content at ordinary and narrow widths.

import type { Locator, Page } from "@playwright/test";

import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, SETTINGS, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", store: { layout: { environment: "env-demo", session: "s1" } } });

/** Opens a session with a turn that can receive scripted output. */
async function started(page: Page, daemon: FakeDaemon) {
  const live = daemon.live("s1");
  await openApp(page);
  const session = panel(page, "Session");
  await messageBox(page).fill("Read the transcript");
  await session.getByRole("button", { name: "Send" }).click();
  await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
  return { live, session };
}

async function dragSelect(page: Page, target: Locator, expected: string): Promise<void> {
  await target.scrollIntoViewIfNeeded();
  const points = await target.evaluate((element, text) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let node = walker.nextNode();
    while (node && !node.textContent?.includes(text)) node = walker.nextNode();
    if (!node) throw new Error(`Text not found in target: ${text}`);
    const start = node.textContent!.indexOf(text);
    const range = document.createRange();
    range.setStart(node, start);
    range.setEnd(node, start + text.length);
    const rects = [...range.getClientRects()];
    const first = rects[0];
    const last = rects.at(-1);
    if (!first || !last) throw new Error(`Text has no rendered bounds: ${text}`);
    return { x1: first.left + 1, y1: (first.top + first.bottom) / 2, x2: last.right - 1, y2: (last.top + last.bottom) / 2 };
  }, expected);
  await page.mouse.move(points.x1, points.y1);
  await page.mouse.down();
  await page.mouse.move(points.x2, points.y2, { steps: 5 });
  await page.mouse.up();
  await expect.poll(() => page.evaluate(() => window.getSelection()?.toString())).toBe(expected);
}

async function textLayout(target: Locator, sample: string) {
  return target.evaluate((element, text) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let node = walker.nextNode();
    while (node && !node.textContent?.includes(text)) node = walker.nextNode();
    if (!node) throw new Error(`Text not found in target: ${text}`);
    const start = node.textContent!.indexOf(text);
    const range = document.createRange();
    range.setStart(node, start);
    range.setEnd(node, start + text.length);
    const rects = [...range.getClientRects()];
    const clipped: string[] = [];
    const overflow: { element: string; permitted: boolean }[] = [];
    for (let parent = element as HTMLElement | null; parent; parent = parent.parentElement) {
      const style = getComputedStyle(parent);
      const left = parent.getBoundingClientRect().left + parent.clientLeft;
      const top = parent.getBoundingClientRect().top + parent.clientTop;
      const right = left + parent.clientWidth;
      const bottom = top + parent.clientHeight;
      if (["hidden", "clip"].includes(style.overflowX) && rects.some((rect) => rect.left < left - 1 || rect.right > right + 1)) clipped.push(parent.tagName.toLowerCase());
      if (["hidden", "clip"].includes(style.overflowY) && rects.some((rect) => rect.top < top - 1 || rect.bottom > bottom + 1)) clipped.push(parent.tagName.toLowerCase());
      if (parent.scrollWidth > parent.clientWidth + 1) {
        overflow.push({ element: parent.tagName.toLowerCase(), permitted: parent.tagName === "PRE" && ["auto", "scroll"].includes(style.overflowX) });
      }
      if (parent.matches(".conversation")) break;
    }
    if (rects.some((rect) => rect.left < -1 || rect.right > innerWidth + 1 || rect.top < -1 || rect.bottom > innerHeight + 1)) clipped.push("viewport");
    return { rectCount: rects.length, clipped, overflow };
  }, sample);
}

async function openAppearance(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).press("Enter");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
  await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
  return settings;
}

test("fresh and reset reading sizes are 95 percent while interface scale stays at 100 percent", async ({ page }) => {
  await openApp(page);
  const rootScale = () => page.locator("html").evaluate((root) => ({
    app: root.style.getPropertyValue("--ui-scale"),
    prose: root.style.getPropertyValue("--prose-scale"),
    code: root.style.getPropertyValue("--code-scale"),
  }));
  await expect.poll(rootScale).toEqual({ app: "1", prose: "0.95", code: "0.95" });

  const settings = await openAppearance(page);
  await settings.getByRole("slider", { name: "Message text" }).fill("1");
  await settings.getByRole("slider", { name: "Code text" }).fill("1.3");
  await settings.getByRole("slider", { name: "Interface scale" }).fill("1.1");
  await expect.poll(rootScale).toEqual({ app: "1.1", prose: "1", code: "1.3" });

  await settings.getByRole("button", { name: "Reset Message text to its default" }).click();
  await settings.getByRole("button", { name: "Reset Code text to its default" }).click();
  await expect.poll(rootScale).toEqual({ app: "1.1", prose: "0.95", code: "0.95" });
});

test.describe("saved reading sizes", () => {
  test.use({ store: { settings: { ...SETTINGS, version: 3, uiScale: 1, proseScale: 1, codeScale: 1.35 } } });

  test("100 percent and enlarged sizes survive reload", async ({ page }) => {
    await openApp(page);
    const scales = () => page.locator("html").evaluate((root) => [
      root.style.getPropertyValue("--ui-scale"),
      root.style.getPropertyValue("--prose-scale"),
      root.style.getPropertyValue("--code-scale"),
    ]);
    await expect.poll(scales).toEqual(["1", "1", "1.35"]);
    await page.reload();
    await expect.poll(scales).toEqual(["1", "1", "1.35"]);
  });
});

test("prose, inline code, code blocks and expanded tool results stay selectable in a narrow session", async ({ page, daemon }) => {
  const { live, session } = await started(page, daemon);
  live.say("Prose selection marker beside `inlineSelectionMarker`.\n\n```ts\nconst codeSelectionMarker = true;\n```\n");
  live.tool("read-1", "run_command", "read transcript fixture", "toolSelectionMarker output");
  live.end();

  const prose = session.getByText("Prose selection marker beside", { exact: false });
  const inline = session.getByText("inlineSelectionMarker", { exact: true });
  const code = session.locator("pre").filter({ hasText: "codeSelectionMarker" });
  const group = session.locator(".tool-group").last();
  const toolLine = group.getByRole("button", { name: /Ran 1 command/ });
  await expect(prose).toBeVisible();
  await expect(inline).toBeVisible();
  await expect(code).toBeVisible();
  await toolLine.click();
  const output = group.locator("pre").filter({ hasText: "toolSelectionMarker" });
  await expect(output).toBeVisible();

  for (const [target, text] of [[prose, "Prose selection marker"], [inline, "inlineSelectionMarker"], [code, "codeSelectionMarker"], [output, "toolSelectionMarker"]] as const) {
    await dragSelect(page, target, text);
    await expect(target).toBeInViewport();
    const layout = await textLayout(target, text);
    expect(layout.rectCount).toBeGreaterThan(0);
    expect(layout.clipped).toEqual([]);
    expect(layout.overflow.filter((entry) => !entry.permitted)).toEqual([]);
  }

  await page.setViewportSize({ width: 390, height: 800 });
  for (const [target, text] of [[prose, "Prose selection marker"], [inline, "inlineSelectionMarker"], [code, "codeSelectionMarker"], [output, "toolSelectionMarker"]] as const) {
    await expect(target).toBeVisible();
    await dragSelect(page, target, text);
    await expect(target).toBeInViewport();
    const layout = await textLayout(target, text);
    expect(layout.rectCount).toBeGreaterThan(0);
    expect(layout.clipped).toEqual([]);
    expect(layout.overflow.filter((entry) => !entry.permitted)).toEqual([]);
  }
});

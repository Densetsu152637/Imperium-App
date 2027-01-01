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

async function selectText(target: Locator, expected: string): Promise<void> {
  await target.scrollIntoViewIfNeeded();
  await target.evaluate((element, text) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let node = walker.nextNode();
    while (node && !node.textContent?.includes(text)) node = walker.nextNode();
    if (!node) throw new Error(`Text not found in target: ${text}`);
    const start = node.textContent!.indexOf(text);
    const range = document.createRange();
    range.setStart(node, start);
    range.setEnd(node, start + text.length);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
  }, expected);
  await expect.poll(() => target.evaluate(() => window.getSelection()?.toString())).toBe(expected);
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
    await selectText(target, text);
    await expect(target).toBeInViewport();
  }

  await page.setViewportSize({ width: 390, height: 800 });
  for (const [target, text] of [[prose, "Prose selection marker"], [inline, "inlineSelectionMarker"], [code, "codeSelectionMarker"], [output, "toolSelectionMarker"]] as const) {
    await expect(target).toBeVisible();
    await selectText(target, text);
    await expect(target).toBeInViewport();
  }
});

// The walk over the whole of the reworked interface (UX1/END-1): every settings page, the
// environment window, Local models, the account dialog and a session at each output level, in
// dark and light at 1280, 600 and 400 px, by keyboard only (Tab, the arrows, Enter and Escape);
// the settings under forced colours, reduced motion and scale 1.5; every background in both
// themes photographed for the owner; and every "Settings, <name>" the app says, held to the
// sidebar. Pictures go to test-results/matrix/<browser>/sweep-*/.
//
// The walks are Chromium's: it is what Windows' web view is, and WebKit's Tab skips buttons on
// some systems.

import { mkdirSync, readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";

import type { Locator, Page } from "@playwright/test";

import type { ConfigEntry } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { expect, SETTINGS, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";
import { matrixFolder } from "./matrix.ts";
import { COLOUR_IDS, COLOURS } from "../src/settings/colours.ts";
import { CONFIG_SECTIONS, PREFIX_PANES, SECTION_PANES, SETTINGS_PAGES, SETTINGS_SECTIONS } from "../src/settings/sections.ts";

const WIDTHS = [1280, 600, 400] as const;
const THEMES = ["dark", "light"] as const;
const HEIGHT = 800;
const STORE = { layout: { environment: "env-demo", session: "s1" } };
const GROUPS = [...new Set(SETTINGS_PAGES.map((page) => page.group))];

/** One daemon setting for every pane of daemon settings, so each page of the sidebar shows. */
const EVERY_PANE: ConfigEntry[] = Object.keys(CONFIG_SECTIONS).map((id) => {
  // A runtime's section shows when the user set one of its keys.
  const prefix = Object.entries(PREFIX_PANES).find(([, pane]) => pane === `config:${id}`)?.[0];
  const section = prefix ?? `${Object.entries(SECTION_PANES).find(([, pane]) => pane === `config:${id}`)?.[0] ?? id}.`;
  const key = `${section}example_switch`;
  return {
    key,
    section: key.split(".")[0],
    label: `Example switch for ${CONFIG_SECTIONS[id]}`,
    description: "An example.",
    kind: "bool",
    options: [],
    default: false,
    value: false,
    source: prefix ? "user" : "default",
    restart: false,
  };
});

const focused = (target: Locator): Promise<boolean> => target.evaluate((element) => element === document.activeElement);

/** Presses Tab until `target` has the focus; fails when the keyboard never gets there. */
async function tabTo(page: Page, target: Locator): Promise<void> {
  await expect(target).toBeVisible();
  for (let presses = 0; presses < 300; presses += 1) {
    if (await focused(target)) return;
    await page.keyboard.press("Tab");
  }
  await expect(target, "reached by Tab").toBeFocused();
}

/** The focus is on something inside `surface`, not dropped on the page. */
async function expectFocusInside(surface: Locator): Promise<void> {
  await expect
    .poll(() => surface.evaluate((root) => root !== document.activeElement?.ownerDocument.body && root.contains(document.activeElement)), { message: "the focus stays inside" })
    .toBe(true);
}

/** Nothing under `surface` that scrolls up and down, nor the page, scrolls sideways too. */
async function expectNoSidewaysScroll(surface: Locator, where: string): Promise<void> {
  await expect
    .poll(
      () =>
        surface.evaluate((root) => {
          const page = document.documentElement;
          const found = page.scrollWidth > page.clientWidth + 1 ? [`page ${page.scrollWidth}>${page.clientWidth}`] : [];
          for (const element of [root, ...root.querySelectorAll("*")]) {
            const style = getComputedStyle(element);
            if (!/auto|scroll/.test(style.overflowY) || element.closest("pre, textarea")) continue;
            if (element.scrollWidth > element.clientWidth + 1) found.push(`${element.className} ${element.scrollWidth}>${element.clientWidth}`);
          }
          return found;
        }),
      { message: `${where}: no sideways scroll` },
    )
    .toEqual([]);
}

async function expectSound(page: Page, surface: Locator, where: string): Promise<void> {
  await expectNoSidewaysScroll(surface, where);
  await expectAccessible(page, where);
}

/** What under `surface` is styled to animate or transition for more than 1 ms. */
const movingStyles = (surface: Locator): Promise<string[]> =>
  surface.evaluate((root) =>
    [root, ...root.querySelectorAll("*")].flatMap((element) =>
      [null, "::before", "::after"].flatMap((pseudo) => {
        const style = getComputedStyle(element, pseudo);
        return (["animationDuration", "transitionDuration"] as const)
          .filter((property) => style[property].split(",").some((one) => Number.parseFloat(one) > 0.001))
          .map((property) => `${element.tagName.toLowerCase()}.${element.getAttribute("class") ?? ""}${pseudo ?? ""} ${property} ${style[property]}`);
      }),
    ),
  );

/** Opens Settings by its shortcut and Tabs to the first entry of the sidebar. */
async function openSettings(page: Page): Promise<{ settings: Locator; items: Locator }> {
  await openApp(page);
  await page.keyboard.press("Control+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  const items = settings.locator(".settings-nav-item");
  await expect(items).toHaveCount(SETTINGS_PAGES.length);
  await tabTo(page, items.first());
  return { settings, items };
}

/** Chooses each page of `group` with the arrows and Enter, then calls `check` on it. */
async function walkPages(page: Page, group: string, check: (settings: Locator, label: string) => Promise<void>): Promise<void> {
  const { settings, items } = await openSettings(page);
  await page.keyboard.press("Home");
  let at = 0;
  for (const [index, entry] of SETTINGS_PAGES.entries()) {
    if (entry.group !== group) continue;
    for (; at < index; at += 1) await page.keyboard.press("ArrowDown");
    const item = items.nth(index);
    await expect(item).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(settings.getByRole("heading", { name: entry.label, level: 2 })).toBeVisible();
    // Choosing keeps the focus on the entry, Tab goes on into the window and Shift+Tab comes back.
    await expect(item).toBeFocused();
    await check(settings, entry.label);
    await page.keyboard.press("Tab");
    await expectFocusInside(settings);
    await page.keyboard.press("Shift+Tab");
    await expect(item).toBeFocused();
  }
  await page.keyboard.press("Escape");
  await expect(settings).toHaveCount(0);
}

/** Resizes an open dialog and checks each section of its sidebar at this width. */
async function walkDialog(page: Page, dialog: Locator, where: string, width: number): Promise<void> {
  await page.setViewportSize({ width, height: HEIGHT });
  await expectFocusInside(dialog);
  const items = dialog.locator(".settings-nav-item");
  const count = await items.count();
  if (count === 0) await expectSound(page, dialog, `${where} at ${width}`);
  for (let index = 0; index < count; index += 1) {
    await tabTo(page, items.nth(index));
    await page.keyboard.press("Enter");
    await expectFocusInside(dialog);
    await expectSound(page, dialog, `${where} at ${width}, section ${index + 1}`);
  }
}

for (const theme of THEMES) {
  test.describe(`the walk, ${theme}`, () => {
    test.use({ viewport: { width: 1280, height: HEIGHT }, colorScheme: theme, store: STORE });
    test.skip(({ browserName }) => browserName !== "chromium");

    for (const width of WIDTHS) {
      for (const group of GROUPS) {
        test(`every ${group} settings page at ${width} px by keyboard`, async ({ page, daemon }) => {
          daemon.config = EVERY_PANE;
          await page.setViewportSize({ width, height: HEIGHT });
          await walkPages(page, group, (settings, label) => expectSound(page, settings, `sweep ${theme} ${width}: ${label}`));
        });
      }
    }

    for (const [index, width] of WIDTHS.entries()) {
      test(`the environment window at ${width} px by keyboard`, async ({ page }) => {
        await openApp(page);
        const more = panel(page, "Projects").getByRole("button", { name: "More for demo", exact: true });
        await tabTo(page, more);
        await page.keyboard.press("Enter");
        const edit = page.getByRole("menuitem", { name: "Edit", exact: true });
        await expect(page.getByRole("menu")).toBeVisible();
        for (let presses = 0; presses < 20 && !(await focused(edit)); presses += 1) await page.keyboard.press("ArrowDown");
        await expect(edit).toBeFocused();
        await page.keyboard.press("Enter");
        const dialog = page.getByRole("dialog").filter({ has: page.getByRole("button", { name: "Sessions", exact: true }) });
        await expect(dialog).toBeVisible();
        // Replay the resize path to this width without repeating earlier accessibility scans.
        for (const earlier of WIDTHS.slice(0, index)) {
          await page.setViewportSize({ width: earlier, height: HEIGHT });
          await expectFocusInside(dialog);
        }
        await walkDialog(page, dialog, `sweep ${theme} environment`, width);
        await page.keyboard.press("Escape");
        await expect(page.getByRole("dialog")).toHaveCount(0);
        // Narrow layouts remove the Projects panel and its opener.
        const focusTarget = (await more.isVisible()) ? more : page.locator("[data-focus-home]");
        await expect(focusTarget).toBeFocused();
      });
    }

    for (const [name, button] of [
      ["Local models", "Local models"],
      ["the account dialog", "Account"],
    ] as const) {
      test(`${name} at every width by keyboard`, async ({ page }) => {
        await openApp(page);
        const opener = page.getByRole("banner").getByRole("button", { name: button, exact: true });
        await tabTo(page, opener);
        await page.keyboard.press("Enter");
        if (button === "Account") {
          // Signed out, the button opens a menu; its first entry opens the dialog.
          await expect(page.getByRole("menuitem", { name: "Create account", exact: true })).toBeFocused();
          await page.keyboard.press("Enter");
        }
        const dialog = page.getByRole("dialog");
        await expect(dialog).toBeVisible();
        for (const width of WIDTHS) await walkDialog(page, dialog, `sweep ${theme} ${name}`, width);
        await page.setViewportSize({ width: 1280, height: HEIGHT });
        await page.keyboard.press("Escape");
        await expect(dialog).toHaveCount(0);
        await expect(opener).toBeFocused();
      });
    }

    test("a session at each output level and width by keyboard", async ({ page, daemon }) => {
      const live = daemon.live("s1");
      await openApp(page);
      const session = panel(page, "Session");
      await tabTo(page, messageBox(page));
      await page.keyboard.type("Check everything");
      await page.keyboard.press("Enter");
      await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
      live.think("Planning the checks.");
      live.tool("v0", "run_command", "a command with a name long enough to need wrapping in a narrow window", "ok");
      live.tool("v1", "run_command", "step 1", "ok");
      live.say("Both passed.");
      for (const level of ["Thinking", "Verbose", "Summary", "Normal"]) {
        await page.setViewportSize({ width: 1280, height: HEIGHT });
        await page.keyboard.press("Control+o");
        await expect(session.getByText(`Session output: ${level}`)).toHaveCount(1);
        for (const width of WIDTHS) {
          await page.setViewportSize({ width, height: HEIGHT });
          await expect(messageBox(page)).toBeFocused();
          await expectSound(page, session, `sweep ${theme} session ${level} at ${width}`);
        }
      }
    });
  });
}

test.describe("forced colours, reduced motion and scale 1.5", () => {
  test.use({ viewport: { width: 1280, height: HEIGHT }, colorScheme: "dark", forcedColors: "active", store: { ...STORE, settings: { ...SETTINGS, uiScale: 1.5 } } });
  test.skip(({ browserName }) => browserName !== "chromium");

  for (const group of GROUPS) {
    test(`every ${group} settings page holds`, async ({ page, daemon }, testInfo) => {
      daemon.config = EVERY_PANE;
      await page.emulateMedia({ reducedMotion: "reduce" });
      const folder = matrixFolder(testInfo, "sweep-forced");
      mkdirSync(folder, { recursive: true });
      await walkPages(page, group, async (settings, label) => {
        await expect.poll(() => page.locator("html").evaluate((root) => root.style.getPropertyValue("--ui-scale"))).toBe("1.5");
        await expectNoSidewaysScroll(settings, `forced: ${label}`);
        // The chosen page is told apart from its neighbours by more than its text.
        const paint = (chosen: boolean) =>
          settings.locator(chosen ? ".settings-nav-item.active" : ".settings-nav-item:not(.active)").first().evaluate((element) => {
            const style = getComputedStyle(element);
            const before = getComputedStyle(element, "::before");
            // Only what forced colours draw: they paint a soft background as the canvas and drop
            // shadows, and the outline is the focus ring, which the chosen entry holds here.
            return [style.borderTopColor, style.borderLeftColor, before.content, before.backgroundColor].join("|");
          });
        expect(await paint(true), `forced: ${label} is marked in the sidebar`).not.toBe(await paint(false));
        await expect
          .poll(() => settings.evaluate((root) => root.getAnimations({ subtree: true }).filter((one) => one.playState === "running" && Number(one.effect?.getTiming().duration) > 1).length), { message: `reduced motion: ${label}` })
          .toBe(0);
        // Read once, not polled: a short transition that runs and ends would pass the poll above.
        expect(await movingStyles(settings), `reduced motion: ${label}`).toEqual([]);
        await page.screenshot({ path: join(folder, `${label.replaceAll(/\W+/g, "-")}.png`), animations: "disabled", caret: "hide", scale: "css" });
      });
    });
  }
});

test.describe("the backgrounds", () => {
  test.use({ viewport: { width: 1280, height: HEIGHT }, colorScheme: "dark", store: STORE });
  test.skip(({ browserName }) => browserName !== "chromium");

  for (const [index, id] of COLOUR_IDS.entries()) {
    test(`${id} is chosen by keyboard and photographed in both themes`, async ({ page }, testInfo) => {
      const folder = matrixFolder(testInfo, "sweep-backgrounds");
      mkdirSync(folder, { recursive: true });
      await openApp(page);
      await page.keyboard.press("Control+,");
      const settings = page.getByRole("dialog", { name: "Settings" });
      await tabTo(page, settings.getByRole("button", { name: "Appearance", exact: true }));
      await page.keyboard.press("Enter");
      const radios = settings.getByRole("radiogroup", { name: "Background" }).getByRole("radio");
      await expect(radios).toHaveCount(COLOUR_IDS.length);
      await tabTo(page, settings.getByRole("radiogroup", { name: "Background" }).getByRole("radio", { checked: true }));
      await page.keyboard.press("Home");
      for (let step = 0; step < index; step += 1) await page.keyboard.press("ArrowRight");
      await expect(radios.nth(index)).toBeFocused();
      await expect(radios.nth(index)).toBeChecked();
      await expect(radios.nth(index)).toHaveAccessibleName(COLOURS[id].label);
      await expect(page.locator("html")).toHaveAttribute("data-dark", id);
      for (const theme of THEMES) {
        await page.emulateMedia({ colorScheme: theme });
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        await expectAccessible(page, `sweep ${theme} background ${id}`);
        await page.screenshot({ path: join(folder, `${theme}-${id}.png`), animations: "disabled", caret: "hide", scale: "css" });
      }
    });
  }
});

const REPOSITORY = resolve(import.meta.dirname, "../../..");

/** The app's own sources: what it can say to a person. Test files are left out. */
function sources(): string[] {
  const roots = ["apps/desktop/src", "apps/desktop/src-tauri/src", ...["crates", "packages"].flatMap((top) => readdirSync(join(REPOSITORY, top)).map((name) => `${top}/${name}/src`))];
  return roots.flatMap((root) => {
    let names: string[];
    try {
      names = readdirSync(join(REPOSITORY, root), { recursive: true, encoding: "utf8" });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT" || (error as NodeJS.ErrnoException).code === "ENOTDIR") return [];
      throw error;
    }
    return names
      .map((name) => join(REPOSITORY, root, name))
      .filter((path) => /\.(rs|ts|tsx)$/.test(path) && !/([\\/]tests[\\/]|[\\/_]tests?\.rs$|\.test\.tsx?$)/.test(path));
  });
}

/**
 * Every name a text puts after "Settings" (`Settings → <name>`, `Settings -> <name>` or, in a
 * sentence or a string, `Settings, <name>`), as the text from the name on. Comment lines are not
 * the app's words, except the command line's `///`, which is its help.
 */
function namedInSettings(path: string, text: string): string[] {
  const help = /[\\/]imperium-cli[\\/]/.test(path) ? "(?!\\/)" : "";
  const said = text
    .replaceAll(/^\s*\/\*[\s\S]*?\*\//gm, " ")
    .replaceAll(/\{\/\*[\s\S]*?\*\/\}/g, " ")
    .replaceAll(new RegExp(`^\\s*\\/\\/${help}.*$`, "gm"), " ")
    // A string carried over to the next line.
    .replaceAll(/\\\r?\n\s*/g, "")
    .replaceAll(/\s+/g, " ");
  const found = [...said.matchAll(/\bSettings ?(?:→|->) ?(?=[A-Za-z])/g), ...said.matchAll(/(?:\b(?:[Ii]n|[Uu]nder|[Ss]ee|[Oo]pen|[Ff]rom|on|or|to) |["'`])Settings, (?=[A-Z]|llama|vLLM)/g)];
  return found.map((match) => said.slice(match.index + match[0].length, match.index + match[0].length + 60));
}

test("every Settings name the app says is a page, a section or a heading", () => {
  const headings = [...readFileSync(join(REPOSITORY, "apps/desktop/src/settings/configGroups.ts"), "utf8").matchAll(/\["[^"]+", "([^"]+)"\]/g)].map((match) => match[1]);
  const names = [...SETTINGS_PAGES.map((page) => page.label), ...SETTINGS_SECTIONS.map((section) => section.label), ...headings];
  // "Privacy" is in the operating system's settings, not the app's.
  const known = (said: string): boolean => [...names, "Privacy"].some((name) => said.startsWith(name) && !/^[A-Za-z]/.test(said.slice(name.length)));

  let seen = 0;
  const unknown: string[] = [];
  for (const path of sources()) {
    for (const said of namedInSettings(path, readFileSync(path, "utf8"))) {
      seen += 1;
      if (!known(said)) unknown.push(`${relative(REPOSITORY, path).replaceAll("\\", "/")}: ${said.slice(0, 40)}`);
    }
  }
  // The scan finds the texts at all: the app says more than twenty.
  expect(seen).toBeGreaterThan(20);
  expect(unknown).toEqual([]);
});

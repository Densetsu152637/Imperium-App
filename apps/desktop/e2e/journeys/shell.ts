// The shell's journeys: J1 (first run), J13 (layout), J14 (keyboard only), J15 (daemon away) and J21 (projects).

import type { Locator, Page } from "@playwright/test";

import { fakeSession } from "../fake-daemon.ts";
import { expect, SETTINGS, type NativeCommands } from "../fixtures.ts";
import { reloadPage } from "../reload-errors.ts";
import { COLUMN_MIN } from "../../src/layout/fold.ts";
import { TOUR_STEPS } from "../../src/tour/tourSteps.ts";
import { messageBox, openApp, panel, type Journey } from "./journey.ts";

/** J1. First run: loading screen, house-models card, the tour to its last step. End: tour ended, no white flash, focus on the app. */
export const J1: Journey = {
  id: "J1",
  title: "first run: loading screen, house models, the tour",
  store: {
    // A new user: the tour has never run (`tour: null`), and no session is open yet.
    settings: { ...SETTINGS, tour: null },
    layout: { environment: "env-demo", session: null },
  },
  async run({ page }) {
    // Hold the app's script back, so the loading screen is what the page shows.
    let release = (): void => undefined;
    const held = new Promise<void>((resolve) => (release = resolve));
    await page.route(/\/assets\/.*\.js$/, async (route) => {
      await held;
      await route.continue();
    });
    await page.goto("/", { waitUntil: "commit" });
    const loading = page.getByRole("status", { name: "Loading Imperium" });
    await expect(loading).toBeVisible();
    // No white flash: before the app runs the page already paints the theme's dark background.
    const luminance = await page.evaluate(() => {
      const [r, g, b] = (getComputedStyle(document.body).backgroundColor.match(/\d+/g) ?? ["255", "255", "255"]).map(Number);
      return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
    });
    expect(luminance).toBeLessThan(0.2);
    release();
    await expect(loading).toHaveCount(0);

    // With no model at all, the new-session view suggests Imperium's own.
    await expect(panel(page, "Session").getByRole("heading", { name: "Imperium's own models" })).toBeVisible();

    // The tour starts by itself and is walked to its last step.
    const tour = page.getByRole("dialog", { name: TOUR_STEPS[0].title });
    await expect(tour).toBeVisible();
    let steps = 1;
    const card = page.getByRole("dialog").filter({ hasText: /^Step \d+ of \d+/ });
    const advance = card.getByRole("button", { name: /^(Next|Use Imperium without an account)$/ });
    while (await advance.isVisible()) {
      await advance.click();
      steps += 1;
      await expect(card).toContainText(`Step ${steps} of`);
    }
    await expect(card.getByRole("heading", { name: TOUR_STEPS[TOUR_STEPS.length - 1].title })).toBeVisible();
    await card.getByRole("button", { name: "Finish" }).click();

    await expect(page.getByRole("dialog")).toHaveCount(0);
    // Focus is back in the app, on something the keyboard can use.
    await expect.poll(() => page.evaluate(() => document.activeElement !== document.body && document.activeElement !== null)).toBe(true);
    await expect(panel(page, "Session").getByRole("heading", { name: "Imperium's own models" })).toBeVisible();
  },
};

/** The windows a detached panel opens, answered as Tauri's window commands do. */
function fakeWindows(native: NativeCommands): { labels: string[] } {
  const open = { labels: [] as string[] };
  native.on("plugin:window|get_all_windows", () => ["main", ...open.labels]);
  native.on("plugin:window|outer_position", () => ({ x: 100, y: 100 }));
  native.on("plugin:window|scale_factor", () => 1);
  native.on("plugin:webview|create_webview_window", ({ options }) => {
    open.labels.push((options as { label: string }).label);
    return null;
  });
  for (const command of ["plugin:window|close", "plugin:window|destroy"]) {
    native.on(command, ({ label }) => {
      open.labels = open.labels.filter((one) => one !== label);
      return null;
    });
  }
  return open;
}

/** The page a detached panel's window would run, as the main window hears it: it notes a request to close and reports the dock. */
async function standInPanelWindow(page: Page, id: string): Promise<{ askedToClose: () => Promise<boolean>; dock: () => Promise<void> }> {
  type Internals = { transformCallback: (handler: (event: { payload: { kind: string; id?: string } }) => void) => number; invoke: (command: string, args: object) => Promise<unknown> };
  type Stand = { __TAURI_INTERNALS__: Internals; __askedToClose?: boolean };
  await page.evaluate(async (id) => {
    const stand = window as unknown as Stand;
    const handler = stand.__TAURI_INTERNALS__.transformCallback(({ payload }) => {
      if (payload.kind === "close" && payload.id === id) stand.__askedToClose = true;
    });
    await stand.__TAURI_INTERNALS__.invoke("plugin:event|listen", { event: "imperium://panel-window", handler });
  }, id);
  return {
    askedToClose: () => page.evaluate(() => (window as unknown as Stand).__askedToClose === true),
    dock: () =>
      page.evaluate(async (id) => {
        await (window as unknown as Stand).__TAURI_INTERNALS__.invoke("plugin:event|emit", { event: "imperium://panel-window", payload: { kind: "dock", id } });
      }, id),
  };
}

/** The left edge of a panel, to tell which column it is in. */
const left = async (region: Locator): Promise<number> => (await region.boundingBox())?.x ?? Number.NaN;

/** Drags the panel `name` by its header, in the layout editor, to just above the panel `above`. */
async function dragPanel(page: Page, name: string, above: string): Promise<void> {
  const from = await panel(page, name).getByRole("heading", { name, exact: true }).boundingBox();
  const to = await panel(page, above).getByRole("heading", { name: above, exact: true }).boundingBox();
  if (!from || !to) throw new Error(`no header for ${name} or ${above}`);
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  // In steps: the editor starts a drag once the pointer has moved a little, then follows it.
  await page.mouse.move(to.x + to.width / 2, to.y + 2, { steps: 12 });
  await page.mouse.up();
}

/**
 * J13. Layout: fold a panel, move one with the editor, detach one, dock it, narrow the window
 * below 600 px and open a sheet. End: layout restored after reload.
 */
export const J13: Journey = {
  id: "J13",
  title: "fold, move, detach, dock, narrow, reload",
  // The window that exactly fits the column minimums: every column still shows, at its narrowest.
  extraSizes: [{ width: COLUMN_MIN.sidebar + COLUMN_MIN.session + COLUMN_MIN.side, height: 900 }],
  async run({ page, native }) {
    const windows = fakeWindows(native);
    await openApp(page);

    // Fold.
    await panel(page, "Agents").getByRole("button", { name: "Collapse Agents" }).click();
    const unfold = panel(page, "Agents").getByRole("button", { name: "Expand Agents" });
    await expect(unfold).toHaveAttribute("aria-expanded", "false");

    // Move, in the editor: Review goes from the side column to the sidebar, above Projects.
    const editLayout = page.getByRole("banner").getByRole("button", { name: "Edit layout" });
    await editLayout.click();
    const editor = page.getByRole("region", { name: "Layout editor" });
    await expect(editor).toBeVisible();

    // Restore the initially closed Files panel using only the keyboard, then verify the same
    // picker writes to the project's layout and the global layout independently.
    const picker = editor.getByRole("button", { name: "Add or restore panel" });
    await picker.focus();
    await page.keyboard.press("ArrowDown");
    const restoreFiles = page.getByRole("menuitem", { name: "Restore Files" });
    await expect(restoreFiles).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(panel(page, "Files")).toBeVisible();
    await editor.getByRole("button", { name: "Save as project layout" }).click();
    await panel(page, "Files").getByRole("button", { name: "Files options" }).click();
    await page.getByRole("menuitem", { name: "Remove Files from workspace" }).click();
    await expect(panel(page, "Files")).toHaveCount(0);
    await picker.focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(panel(page, "Files")).toBeVisible();
    await reloadPage(page);
    await expect(panel(page, "Files")).toBeVisible();
    await editLayout.click();
    await expect(page.getByRole("region", { name: "Layout editor" }).getByRole("button", { name: "Use global layout" })).toBeVisible();
    await page.getByRole("region", { name: "Layout editor" }).getByRole("button", { name: "Use global layout" }).click();
    await expect(panel(page, "Files")).toHaveCount(0);
    const globalPicker = page.getByRole("region", { name: "Layout editor" }).getByRole("button", { name: "Add or restore panel" });
    await globalPicker.focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(panel(page, "Files")).toBeVisible();

    expect(await left(panel(page, "Review"))).toBeGreaterThan(await left(panel(page, "Session")));
    await dragPanel(page, "Review", "Projects");
    await expect.poll(async () => (await left(panel(page, "Review"))) < (await left(panel(page, "Session")))).toBe(true);
    await editor.getByRole("button", { name: "Done", exact: true }).click();
    await expect(editor).toHaveCount(0);

    // Detach: the panel leaves the window for one of its own.
    await panel(page, "Models").getByRole("button", { name: "Models options" }).click();
    await page.getByRole("menuitem", { name: "Open in its own window" }).click();
    await expect(panel(page, "Models")).toHaveCount(0);
    await expect.poll(() => windows.labels.length).toBe(1);

    // Dock: its chip in the editor's Windows strip asks the window to close; the panel comes back
    // only once the window, which may hold unsaved text, says it has docked.
    const panelWindow = await standInPanelWindow(page, "models");
    await editLayout.click();
    const restoreMenu = page.getByRole("region", { name: "Layout editor" }).getByRole("button", { name: "Add or restore panel" });
    await restoreMenu.click();
    await expect(page.getByRole("menuitem", { name: "Restore Models" })).toHaveCount(0);
    await page.keyboard.press("Escape");
    await page.getByRole("group", { name: "Windows" }).getByRole("button", { name: "Models" }).click();
    await expect.poll(panelWindow.askedToClose).toBe(true);
    await expect(panel(page, "Models")).toHaveCount(0);
    windows.labels.length = 0;
    await panelWindow.dock();
    await expect(panel(page, "Models")).toBeVisible();
    await editor.getByRole("button", { name: "Done", exact: true }).click();

    // Narrow: below 600 px only the session shows, and the sidebar opens as a sheet over it.
    await page.setViewportSize({ width: 560, height: 800 });
    await expect(panel(page, "Projects")).toBeHidden();
    const sidebar = page.getByRole("banner").getByRole("button", { name: "Sidebar" });
    await sidebar.click();
    await expect(panel(page, "Projects")).toBeVisible();
    await expect(panel(page, "Review")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(panel(page, "Projects")).toBeHidden();
    await expect(sidebar).toBeFocused();
    await page.setViewportSize({ width: 1440, height: 900 });
    await expect(panel(page, "Projects")).toBeVisible();

    // Reload: the window opens as it was left.
    await reloadPage(page);
    await expect(panel(page, "Session").getByRole("heading", { name: "Fix the parser" })).toBeVisible();
    await expect(panel(page, "Agents").getByRole("button", { name: "Expand Agents" })).toHaveAttribute("aria-expanded", "false");
    await expect(panel(page, "Models")).toBeVisible();
    expect(await left(panel(page, "Review"))).toBeLessThan(await left(panel(page, "Session")));
  },
};

/**
 * Whether the focused element shows where focus is: an outline, a ring drawn as a shadow, or, in a
 * field being typed in, its caret.
 */
async function focusIsVisible(page: Page): Promise<boolean> {
  return page.evaluate(() => {
    const active = document.activeElement;
    if (!active || active === document.body) return false;
    const style = getComputedStyle(active);
    const outlined = style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0;
    const typing = active.matches("input, textarea") && style.caretColor !== "rgba(0, 0, 0, 0)";
    return outlined || style.boxShadow !== "none" || typing;
  });
}

/** Whether focus is on nothing: the document's body or its root element. */
const focusIsOnPage = (page: Page): Promise<boolean> =>
  page.evaluate(() => !document.activeElement || document.activeElement === document.body || document.activeElement === document.documentElement);

/** J14. Keyboard only: open the palette, switch session, open Settings to a section, close with Esc. End: no pointer used; focus always visible. */
export const J14: Journey = {
  id: "J14",
  title: "keyboard only: palette, session, settings, Esc",
  async run({ page, daemon }) {
    daemon.sessions = [fakeSession("s1", "Fix the parser"), fakeSession("s2", "Write the changelog")];
    await openApp(page);
    const session = panel(page, "Session");
    await expect(session.getByRole("heading", { name: "Fix the parser" })).toBeVisible();
    // Into the page by keyboard, as a user tabbing in.
    await page.keyboard.press("Tab");
    expect(await focusIsVisible(page)).toBe(true);

    const palette = page.getByRole("dialog", { name: "Command palette" });
    const search = palette.getByRole("combobox", { name: "Search commands" });
    await page.keyboard.press("ControlOrMeta+k");
    await expect(search).toBeFocused();
    expect(await focusIsVisible(page)).toBe(true);
    await page.keyboard.type("Write the changelog");
    await expect(palette.getByRole("option", { name: /Write the changelog/ }).first()).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Enter");
    await expect(palette).toHaveCount(0);
    await expect(session.getByRole("heading", { name: "Write the changelog" })).toBeVisible();
    // The command replaced the session's column, and whatever had focus in it: focus is never left
    // on the page itself, it goes to the session pane (the window's focus home) and shows there.
    await expect.poll(() => focusIsVisible(page)).toBe(true);
    await expect.poll(() => focusIsOnPage(page)).toBe(false);

    await page.keyboard.press("ControlOrMeta+k");
    await expect(search).toBeFocused();
    await page.keyboard.type("Appearance");
    await expect(palette.getByRole("option", { name: /Appearance/ }).first()).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Enter");
    const settings = page.getByRole("dialog", { name: "Settings" });
    await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
    await expect.poll(() => focusIsVisible(page)).toBe(true);
    expect(await settings.evaluate((dialog) => dialog.contains(document.activeElement))).toBe(true);

    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);
    // The palette's search box opened Settings and is gone with the palette: focus goes to the
    // session pane, not to the page.
    await expect.poll(() => focusIsVisible(page)).toBe(true);
    await expect.poll(() => focusIsOnPage(page)).toBe(false);
    await expect(session.getByRole("heading", { name: "Write the changelog" })).toBeVisible();
  },
};

/**
 * J15. Daemon away: stop it, see the banner, send is disabled, retry; then a send the core refuses
 * shows a failure toast, which is dismissed, and the retry goes through. End: reconnected, the
 * toast dismissed. While the daemon is away Send is disabled and the message stays in the box, so
 * nothing is dropped.
 */
export const J15: Journey = {
  id: "J15",
  title: "daemon away: banner, send, retry",
  // The app's socket to the daemon that went away.
  expectedErrors: [/WebSocket/],
  async run({ page, daemon }) {
    daemon.live("s1");
    await openApp(page);
    const header = page.getByRole("banner");
    // The title bar names the core as every view does (the copy table), never by its binary's name.
    await expect(header.getByText("Imperium Core 0.0.0-fake")).toBeVisible();
    await expect(header.getByText("imperium-core")).toHaveCount(0);

    daemon.drop();
    const banner = page.getByRole("status").filter({ hasText: "Imperium Core is not connected." });
    await expect(banner).toBeVisible();
    await expect(banner).toContainText("Showing what was last known.");
    await expect(header.getByText("Disconnected")).toBeVisible();
    // What was last known stays on screen.
    await expect(panel(page, "Session").getByRole("heading", { name: "Fix the parser" })).toBeVisible();

    await messageBox(page).fill("Are you there?");
    const send = panel(page, "Session").getByRole("button", { name: "Send" });
    // Away, Send is disabled and the message stays in the box: nothing is dropped (FIX-SEND).
    await expect(send).toBeDisabled();
    await expect(messageBox(page)).toHaveValue("Are you there?");
    expect(daemon.called("session.send")).toEqual([]);

    daemon.resume();
    await banner.getByRole("button", { name: "Retry" }).click();
    await expect(banner).toHaveCount(0);
    await expect(header.getByText("Imperium Core 0.0.0-fake")).toBeVisible();
    const original = "Are you there?";
    const refusal = "The session could not take the message.";
    const box = messageBox(page);
    const toast = page.getByRole("alert").filter({ hasText: "Could not send the message" });
    const attempt = expect.objectContaining({ session_id: "s1", text: original });
    await expect(box).toHaveValue(original);
    expect(daemon.called("session.send")).toEqual([]);

    // An empty box gets the refused draft back, and the failure is reported in the app.
    daemon.fail("session.send", refusal);
    await send.click();
    await expect(toast).toContainText(refusal);
    await expect(box).toHaveValue(original);
    await toast.getByRole("button", { name: "Dismiss" }).click();
    await expect(toast).toHaveCount(0);

    // Hold the next refusal until a different draft occupies the composer.
    let release = (): void => undefined;
    const held = new Promise<void>((resolve) => (release = resolve));
    daemon.on("session.send", async () => {
      await held;
      throw new Error(refusal);
    });
    try {
      await send.click();
      await expect.poll(() => daemon.called("session.send")).toEqual([attempt, attempt]);
      await box.fill("A newer draft");
    } finally {
      release();
    }
    await expect(toast).toContainText(refusal);
    const restore = panel(page, "Session").getByRole("button", { name: "Restore failed draft" });
    await expect(restore).toBeDisabled();
    await expect(box).toHaveValue("A newer draft");

    await box.clear();
    await restore.click();
    await expect(box).toBeFocused();
    await expect(box).toHaveValue(original);
    expect(daemon.called("session.send")).toEqual([attempt, attempt]);

    daemon.live("s1");
    await send.click();
    await expect.poll(() => daemon.called("session.send")).toEqual([attempt, attempt, attempt]);
    await expect(panel(page, "Session").getByRole("button", { name: "Stop" })).toBeVisible();
  },
};

/** J21. The merged list: fold a project, search from the list, open a hit. End: the hit's project is open and its session shows. */
export const J21: Journey = {
  id: "J21",
  title: "projects: fold, search, open a session",
  async run({ page }) {
    await openApp(page);
    const projects = panel(page, "Projects");
    const fold = projects.getByRole("button", { name: "Sessions in demo", exact: true });
    await fold.click();
    await expect(fold).toHaveAttribute("aria-expanded", "false");
    await expect(projects.getByRole("list", { name: "Sessions in demo" })).toHaveCount(0);
    await fold.click();
    await expect(projects.getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
  },
};

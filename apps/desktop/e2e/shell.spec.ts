// The shell's own states outside Settings (UX-REWORK/shell-1): panel bodies the keyboard can
// scroll, the Local models list on a light theme, the window while Imperium Core is away, and a
// plain browser preview, where the calls the daemon keeps for the desktop app say so in words.
// And the shell's look (UIX/3): every column a sheet with the gutter round it, and the rail's rows.

import type { Locator, Page } from "@playwright/test";

import { COLUMN_MIN } from "../src/layout/fold.ts";
import { expectAccessible } from "./a11y.ts";
import { FORBIDDEN, RpcFailure, fakeSession } from "./fake-daemon.ts";
import { MODEL_TABLE, fakeLocalModels, localModel } from "./fake-data.ts";
import { SETTINGS, expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";
import { reduceTransparency } from "./transparency.ts";

/** The app's own default arrangement: the side column stacks every panel. */
const DEFAULT_LAYOUT = { environment: "env-demo", session: "s1" };

/** What the daemon says to a call it keeps for the user's own process (imperium-core `rpc/access.rs`). */
const REFUSAL = "only a process of your own on the local socket may list the worktrees, and this connection is not on it";

test.describe("panel bodies", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("a stacked panel that clips its content is a named Tab stop the keyboard scrolls", async ({ page }) => {
    // Short enough that the side column's stacked panels cannot show all they hold. Resources has
    // content (its meters), so its body scrolls. An empty panel is no longer the example: an empty
    // state leaves out what does not fit whole and has nothing to scroll to (panel-fit.spec.ts).
    await page.setViewportSize({ width: 1440, height: 640 });
    await openApp(page);
    const body = page.locator("#panel-body-resources");
    await expect(body).toHaveAttribute("tabindex", "0");
    await expect(page.getByRole("group", { name: "Resources", exact: true })).toBeVisible();
    await expect(page.locator("#panel-body-agents")).not.toHaveAttribute("tabindex", /.*/);
    await body.focus();
    await page.keyboard.press("End");
    await expect.poll(() => body.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-scroll-stops");
  });

  test("a panel body that shows all it holds is not an extra Tab stop", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 2400 });
    await openApp(page);
    await expect(page.locator("#panel-body-agents")).not.toHaveAttribute("tabindex", /.*/);
    await expect(panel(page, "Agents").getByText("Subagents appear here when the agent delegates work.")).toBeInViewport();
  });
});

test.describe("light theme", () => {
  test.use({ colorScheme: "light", viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT } });

  test("a local model that is off says so in words and keeps readable contrast", async ({ page, daemon }) => {
    const local = fakeLocalModels(daemon);
    local.on = true;
    local.runtimeInstalled = true;
    local.models = [localModel("tiny-on", false), { ...localModel("tiny-off", false), own_enabled: false }];
    await openApp(page);
    await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
    const models = page.getByRole("dialog", { name: "Models" });
    const off = models.getByRole("row", { name: /^tiny-off / });
    await expect(off.getByRole("cell").nth(1)).toContainText("off (Switched off for this model");
    // Every row's controls stay inside the dialog (F-08: Test overhung it by 8 px).
    const edge = await models.evaluate((dialog) => dialog.getBoundingClientRect().right);
    for (const test of await models.getByRole("button", { name: "Test", exact: true }).all()) {
      expect((await test.boundingBox())!.x + (await test.boundingBox())!.width).toBeLessThanOrEqual(edge);
    }
    // Not faded: the row is drawn at full opacity, its state carried by the word.
    expect(await off.evaluate((row) => getComputedStyle(row).opacity)).toBe("1");
    await reduceTransparency(page);
    await expectAccessible(page, "shell-local-models-light");
  });
});

test.describe("while Imperium Core is away", () => {
  // A user who has not seen the first-use tips yet: none may show over the disconnected window.
  test.use({ store: { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, tipsSeen: [] } } });

  test("every empty place says why and where the next step is, and Retry reconnects", async ({ page, daemon, browserName }) => {
    daemon.drop();
    await page.goto("/");
    // The empty places say it whether the first attempt is still trying or has failed.
    await expect(page.getByText("Reconnect from the bar at the top of the window.").first()).toBeVisible();
    // No picker waits for profiles a daemon that is not there cannot list.
    await expect(page.getByText("Loading profiles…")).toHaveCount(0);
    // No first-use tip points at a composer that cannot send.
    await page.waitForTimeout(2_000);
    await expect(page.getByRole("button", { name: /^Dismiss tip:/ })).toHaveCount(0);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-disconnected");

    // WebKit keeps a refused WebSocket "connecting" rather than failing it, so the banner never
    // reaches Retry there; reconnecting after a loss is J15's, in both browsers.
    if (browserName === "webkit") return;
    const banner = page.getByRole("status").filter({ hasText: "is not connected" });
    await expect(banner).toBeVisible();
    daemon.resume();
    await banner.getByRole("button", { name: "Retry" }).click();
    await expect(page.getByRole("status").filter({ hasText: "is not connected" })).toHaveCount(0);
    await expect(page.getByText("Reconnect from the bar at the top of the window.")).toHaveCount(0);
  });
});

test.describe("in a plain browser preview", () => {
  test.use({ tauri: false, store: { layout: DEFAULT_LAYOUT } });

  test("a user call the daemon allows is made on the page's own connection", async ({ page, daemon }) => {
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Run the tests");
    await session.getByRole("button", { name: "Send" }).click();
    live.ask(1, "run_command", "npm test");
    const request = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "npm test" });
    await request.getByRole("button", { name: "Deny" }).click();
    await expect(request.getByText("Denied", { exact: true })).toBeVisible();
    await expect.poll(() => [...live.decisions]).toEqual([[1, "deny"]]);
    await expect(page.getByText(/reading 'invoke'/)).toHaveCount(0);
  });

  test("a call the daemon keeps for the desktop app says to open the app, never a raw error", async ({ page, daemon }) => {
    daemon.on("worktrees.list", () => {
      throw new RpcFailure(FORBIDDEN, REFUSAL);
    });
    await openApp(page);
    const worktrees = panel(page, "Worktrees");
    await expect(worktrees.getByRole("alert")).toContainText("Open the Imperium desktop app to do this");
    await expect(worktrees).not.toContainText("only a process of your own");
    await expect(page.getByText(/reading 'invoke'/)).toHaveCount(0);
  });
});

test.describe("panel shortcuts", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("Ctrl+Shift+A goes to the first approval waiting, and says so when none is", async ({ page, daemon }) => {
    await openApp(page);
    // None waiting: the key is not dropped silently.
    await page.keyboard.press("Control+Shift+A");
    await expect(page.getByText("No approvals waiting")).toBeVisible();

    daemon.notify("approval.requested", { id: 4, kind: "push", summary: "Push fix/parser to origin", requested_at: new Date().toISOString() });
    const approvals = page.getByRole("region", { name: /^Waiting on you \(/ });
    await expect(approvals.getByText("Push fix/parser to origin")).toBeVisible();
    await messageBox(page).focus();
    await page.keyboard.press("Control+Shift+A");
    await expect(approvals.getByRole("button", { name: "Allow", exact: true })).toBeFocused();
  });

  test("the other panels toggle with Ctrl+Shift and a letter, and the palette finds approvals", async ({ page }) => {
    await openApp(page);
    const worktrees = panel(page, "Worktrees");
    await expect(worktrees).toBeVisible();
    await page.keyboard.press("Control+Shift+K");
    await expect(worktrees).toHaveCount(0);
    await page.keyboard.press("Control+Shift+K");
    await expect(worktrees).toBeVisible();

    await page.keyboard.press("Control+K");
    const palette = page.getByRole("dialog", { name: "Command palette" });
    await palette.getByRole("combobox", { name: "Search commands" }).fill("approv");
    await expect(palette.getByRole("option").first()).toContainText("Go to approvals");
    await page.keyboard.press("Escape");
  });
});

test.describe("a session whose harness has tools of its own", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  const harness = { name: "user:tooled", closure_hash: "aaa" };
  const check = {
    ok: true,
    harness,
    has_turn: true,
    effects: ["model.loop"],
    tools: [{ name: "ratio__tooled__helper", description: "Helps.", effects: ["context.current", "model.loop"], named_tools: [] }],
    diagnostics: null,
    notices: [],
  };
  const says = "ratio__tooled__helper can run any tool the session allows";

  test("its approval and its permission request say what those can do, before the answer", async ({ page, daemon }) => {
    daemon.sessions = [{ ...fakeSession("s1", "Fix the parser"), harness, permission_mode: "ask" }];
    daemon.on("harnesses.check", () => check);
    const live = daemon.live("s1");
    await openApp(page);

    daemon.notify("approval.requested", { id: 4, kind: "tool", summary: "write_file: notes.txt", requested_at: new Date().toISOString(), session_id: "s1", agent_id: "root" });
    const approvals = page.getByRole("region", { name: /^Waiting on you \(/ });
    await expect(approvals.getByText(says)).toBeVisible();

    const session = panel(page, "Session");
    await messageBox(page).fill("Keep a note");
    await session.getByRole("button", { name: "Send" }).click();
    live.ask(1, "write_file", "write notes.txt");
    const request = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "write notes.txt" });
    await expect(request.getByText(says)).toBeVisible();
    await request.getByRole("button", { name: "Deny", exact: true }).click();
    await expect(request.getByText(says)).toHaveCount(0);
    expect(daemon.called("harnesses.check")).toEqual([{ harness: "user:tooled", test: false, session_id: "s1" }]);
  });

  test("one that cannot be checked is said to be unknown", async ({ page, daemon }) => {
    daemon.sessions = [{ ...fakeSession("s1", "Fix the parser"), harness, permission_mode: "ask" }];
    daemon.fail("harnesses.check", "no");
    await openApp(page);
    daemon.notify("approval.requested", { id: 4, kind: "tool", summary: "write_file: notes.txt", requested_at: new Date().toISOString(), session_id: "s1", agent_id: "root" });
    await expect(page.getByRole("region", { name: /^Waiting on you \(/ }).getByText("is not known: user:tooled could not be checked")).toBeVisible();
  });

  test("a subagent's request says its tools are not known, in a session on the native loop", async ({ page, daemon }) => {
    daemon.sessions = [fakeSession("s1", "Fix the parser")];
    const unknown = "is not known: a subagent can run a harness of its own";
    const live = daemon.live("s1");
    await openApp(page);
    daemon.notify("approval.requested", { id: 4, kind: "tool", summary: "write_file: notes.txt", requested_at: new Date().toISOString(), session_id: "s1", agent_id: "t1" });
    await expect(page.getByRole("region", { name: /^Waiting on you \(/ }).getByText(unknown)).toBeVisible();

    const session = panel(page, "Session");
    await messageBox(page).fill("Audit the lexer");
    await session.getByRole("button", { name: "Send" }).click();
    live.spawn("t1", "Check the lexer");
    daemon.emit("s1", { type: "permission_requested", request_id: 1, tool: "write_file", summary: "write notes.txt" }, "t1");
    live.ask(2, "write_file", "write plan.txt");
    const requests = session.getByRole("group", { name: "Permission request" });
    await expect(requests.filter({ hasText: "write notes.txt" }).getByText(unknown)).toBeVisible();
    // The main agent runs the native loop, which has no tools of its own.
    await expect(requests.filter({ hasText: "write plan.txt" })).toBeVisible();
    await expect(requests.filter({ hasText: "write plan.txt" }).getByText("is not known")).toHaveCount(0);

    // The Agents panel collapses to a strip and back, by keyboard.
    await panel(page, "Agents").getByRole("button", { name: "Collapse agents", exact: true }).press("Enter");
    await expect(panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ })).toBeVisible();
    await panel(page, "Agents").getByRole("button", { name: "Expand agents", exact: true }).press("Enter");
    await expect(panel(page, "Agents").getByText("Main agent")).toBeVisible();

    // The subagent's own log says the same.
    await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ }).first().click();
    await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toBeVisible();
    await expect(requests.filter({ hasText: "write notes.txt" }).getByText(unknown)).toBeVisible();
  });
});

test.describe("the Sky accent", () => {
  const sky = { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, theme: "light", accent: "sky" } };
  test.use({ viewport: { width: 1440, height: 900 }, store: sky });

  const look = (page: import("@playwright/test").Page) =>
    page.evaluate(() => {
      const style = getComputedStyle(document.documentElement);
      return { accent: style.getPropertyValue("--accent").trim(), ink: style.getPropertyValue("--accent-ink").trim(), chosen: document.documentElement.dataset.accent };
    });

  test("on the light theme it is a light sky blue with navy ink, apart from Blue, and the window passes axe", async ({ page, daemon }) => {
    const live = daemon.live("s1");
    await openApp(page);
    const drawn = await look(page);
    expect(drawn).toMatchObject({ accent: "#38bdf8", ink: "#082f49", chosen: "sky" });
    // A primary control and a waiting request draw on the accent.
    await messageBox(page).fill("Run the tests");
    await panel(page, "Session").getByRole("button", { name: "Send" }).click();
    live.ask(1, "run_command", "npm test");
    await expect(panel(page, "Session").getByRole("button", { name: "Allow", exact: true })).toBeVisible();
    await reduceTransparency(page);
    await expectAccessible(page, "shell-sky-light");
  });

  test.describe("forced colours", () => {
    test.use({ forcedColors: "active" });
    test("under forced colours the accent gives way to the system's colours", async ({ page, browserName }) => {
      test.skip(browserName !== "chromium", "only Chromium repaints in the system's colours");
      await openApp(page);
      const send = panel(page, "Session").getByRole("button", { name: "Send" });
      await messageBox(page).fill("x");
      const fill = await send.evaluate((button) => getComputedStyle(button).backgroundColor);
      expect(fill).not.toBe("rgb(56, 189, 248)");
      await expectAccessible(page, "shell-sky-forced");
    });
  });
});

test.describe("the Sky accent on the dark theme", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, theme: "dark", accent: "sky" } } });
  test("is a lighter sky with dark ink; the dark default is untouched", async ({ page }) => {
    await openApp(page);
    const accent = await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--accent").trim());
    expect(accent).toBe("#38bdf8");
  });
});

test.describe("a narrow window", () => {
  test.use({ viewport: { width: 560, height: 800 }, store: { layout: DEFAULT_LAYOUT } });

  test("Edit layout stays focusable and says in words why it cannot open", async ({ page }) => {
    await openApp(page);
    const edit = page.getByRole("banner").getByRole("button", { name: "Edit layout" });
    await expect(edit).toHaveAttribute("aria-disabled", "true");
    await edit.focus();
    await expect(edit).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByText("Editing the layout needs a window at least 600 px wide. Widen the window, then try again.").first()).toBeVisible();
    await expect(page.getByRole("button", { name: "Done", exact: true })).toHaveCount(0);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-narrow");
  });
});

test.describe("the move to environments in a fresh window", () => {
  // The exact session folders the browser walk saw become environments (UX-JOURNEYS/walk-browser-1, F-04).
  const WALK_FOLDERS = [
    String.raw`D:\Imperium-Work\home\sessions\282b36dbaae5f799`,
    String.raw`D:\Imperium-Work\home\sessions\99804f09645832a9`,
    String.raw`D:\Imperium-Work\home\sessions\9a25404b07296d8f`,
    String.raw`D:\Imperium-Work\home\sessions\e23849f65bbf9bd1`,
    String.raw`F:\Git-Worktrees\Imperium-AI\ci-macos`,
    String.raw`F:\Git-Worktrees\Imperium-AI\mcp-perm`,
    String.raw`F:\Git-Worktrees\Imperium-AI\rh4e-test`,
    String.raw`F:\Git-Worktrees\Ratio\r27-scout`,
  ];
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("makes no environment from a session's folder, and warns about none", async ({ page, daemon }) => {
    daemon.sessions = [
      ...daemon.sessions,
      ...WALK_FOLDERS.map((folder, index) => ({ ...fakeSession(`w${index}`, `Walk ${index}`, folder), environment_id: null, worktrees: [] })),
    ];
    const warnings: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "warning") warnings.push(message.text());
    });
    await openApp(page);
    await expect(panel(page, "Projects").getByText("Walk 7")).toBeVisible();
    expect(daemon.called("environments.create")).toEqual([]);
    expect(warnings.filter((text) => text.includes("an environment"))).toEqual([]);
  });
});

test.describe("panel empty states at 1440x900", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT } });

  test("each side panel's empty-state hint shows whole, not clipped by its stacked panel", async ({ page }) => {
    await openApp(page);
    const hints: [string, string][] = [
      ["Agents", "Subagents appear here when the agent delegates work."],
      ["Models", "Add one in Settings → Models"],
      ["Usage", "Add them in Settings → Budgets."],
      ["Worktrees", "Git worktrees of your environments appear here."],
      ["Review", "the harness has no repository."],
    ];
    for (const [name, hint] of hints) {
      const text = panel(page, name).getByText(hint);
      await expect(text).toBeVisible();
      const inside = await text.evaluate((element) => {
        const body = element.closest(".panel-body")!.getBoundingClientRect();
        const box = element.getBoundingClientRect();
        return box.top >= body.top - 1 && box.bottom <= body.bottom + 1;
      });
      expect(inside, `${name}: "${hint}" is clipped`).toBe(true);
    }
  });

  test("a compact empty state adds no side padding to its panel's, so its line has the body's whole width to wrap in", async ({ page }) => {
    await openApp(page);
    const widths = await panel(page, "Agents")
      .getByText("Subagents appear here when the agent delegates work.")
      .evaluate((element) => {
        const body = element.closest(".panel-body")!;
        const style = getComputedStyle(body);
        return { line: element.closest(".empty-state")!.getBoundingClientRect().width, body: body.clientWidth - Number.parseFloat(style.paddingLeft) - Number.parseFloat(style.paddingRight) };
      });
    expect(Math.abs(widths.line - widths.body)).toBeLessThanOrEqual(1);
  });
});

test.describe("light Sky on checked controls", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, theme: "light", accent: "sky" } } });

  test("a checked switch and a ticked checkbox draw white on the deep sky, and pass axe", async ({ page, daemon }) => {
    daemon.models = MODEL_TABLE;
    const local = fakeLocalModels(daemon);
    local.on = true;
    local.runtimeInstalled = true;
    local.models = [localModel("tiny-on", false)];
    await openApp(page);
    // A ticked checkbox: the models to compare, in the session's drawer.
    const session = panel(page, "Session");
    await session.getByRole("button", { name: "Compare models" }).click();
    const box = session.getByRole("region", { name: "Compare models" }).getByRole("checkbox").first();
    await box.check();
    await expect(box).toBeChecked();
    await expect
      .poll(() => box.evaluate((input) => [getComputedStyle(input).backgroundColor, getComputedStyle(input, "::after").backgroundColor]))
      .toEqual(["rgb(2, 119, 181)", "rgb(255, 255, 255)"]);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-sky-checkbox");
    await session.getByRole("region", { name: "Compare models" }).getByRole("button", { name: "Close" }).click();

    // A checked switch: a model's own Enabled switch in Local models.
    await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
    const toggle = page.getByRole("dialog", { name: "Models" }).getByRole("switch", { name: "tiny-on", exact: true });
    await expect(toggle).toBeChecked();
    await expect
      .poll(() =>
        toggle.evaluate((element) => [getComputedStyle(element).backgroundColor, getComputedStyle(element.querySelector(".switch-knob") ?? element).backgroundColor]),
      )
      .toEqual(["rgb(2, 119, 181)", "rgb(255, 255, 255)"]);
    await expectAccessible(page, "shell-sky-switch");
  });
});

/** What `property` computes to when it is set to `var(token)`: a token's value as the engine writes it. */
const tokenValue = (page: Page, token: string, property: "width" | "background-color" | "opacity"): Promise<string> =>
  page.evaluate(
    ([token, property]) => {
      const probe = document.createElement("div");
      probe.style.setProperty(property, `var(${token})`);
      document.body.append(probe);
      const value = getComputedStyle(probe).getPropertyValue(property);
      probe.remove();
      return value;
    },
    [token, property] as const,
  );

/** Where an element is drawn, with its far edges. */
async function edges(locator: Locator): Promise<{ left: number; top: number; right: number; bottom: number; width: number }> {
  const box = await locator.boundingBox();
  if (!box) throw new Error("the element is not drawn");
  return { left: box.x, top: box.y, right: box.x + box.width, bottom: box.y + box.height, width: box.width };
}

/** The sheets of the default window, left to right: the sidebar's rail, the session, the side rail. */
const sheets = (page: Page): Locator[] => [
  page.locator('[data-column="left"] .rail'),
  page.locator('[data-column="main"] > .panel[data-panel="session"]'),
  page.locator('[data-column="right"] .rail'),
];

test.describe("panes and their gutter (UIX/3)", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("the title bar and every column are sheets with --pane-gap between them and round the window's edge", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await openApp(page);
    const gap = Number.parseFloat(await tokenValue(page, "--pane-gap", "width"));
    expect(gap).toBeGreaterThan(0);
    const near = (actual: number, expected: number, what: string) => expect(Math.abs(actual - expected), `${what}: ${actual}, expected ${expected}`).toBeLessThanOrEqual(1);

    const bar = await edges(page.getByRole("banner"));
    near(bar.left, gap, "the title bar's left edge");
    near(bar.top, gap, "the title bar's top edge");
    near(bar.right, 1440 - gap, "the title bar's right edge");

    const [sidebar, session, side] = await Promise.all(sheets(page).map(edges));
    near(sidebar.left, gap, "the sidebar's left edge");
    near(session.left - sidebar.right, gap, "the gutter between the sidebar and the session");
    near(side.left - session.right, gap, "the gutter between the session and the side column");
    near(side.right, 1440 - gap, "the side column's right edge");
    for (const [name, sheet] of [["sidebar", sidebar], ["session", session], ["side column", side]] as const) {
      near(sheet.top - bar.bottom, gap, `the gutter between the title bar and the ${name}`);
      near(sheet.bottom, 900 - gap, `the ${name}'s bottom edge`);
    }
    // Each sheet has a pane's corners and an edge.
    for (const sheet of [page.getByRole("banner"), ...sheets(page)]) {
      const drawn = await sheet.evaluate((element) => {
        const style = getComputedStyle(element);
        return { radius: Number.parseFloat(style.borderTopLeftRadius), edge: Number.parseFloat(style.borderTopWidth) };
      });
      expect(drawn.radius).toBeGreaterThan(0);
      expect(drawn.edge).toBeGreaterThan(0);
    }
  });

  test("the gutter comes out of the panes: a window that exactly fits the column minimums still shows every column, none wider than the window", async ({ page }) => {
    const all = COLUMN_MIN.sidebar + COLUMN_MIN.session + COLUMN_MIN.side;
    await page.setViewportSize({ width: all, height: 900 });
    await openApp(page);
    const gap = Number.parseFloat(await tokenValue(page, "--pane-gap", "width"));
    const cells = page.locator(".split-row > .split-cell:not(.away)");
    await expect(cells).toHaveCount(3);
    const kinds = ["sidebar", "session", "side"] as const;
    for (const [index, kind] of kinds.entries()) {
      const cell = cells.nth(index);
      await expect(cell).toHaveAttribute("data-kind", kind);
      // The column keeps its minimum, gutter included; its sheet is narrower by the gutter.
      expect((await edges(cell)).width).toBeGreaterThanOrEqual(COLUMN_MIN[kind] - 0.5);
      const sheet = await edges(sheets(page)[index]!);
      expect(sheet.width).toBeLessThanOrEqual(COLUMN_MIN[kind] - gap + 0.5);
    }
    // Nothing is pushed past the window's edge.
    expect((await edges(sheets(page)[2]!)).right).toBeLessThanOrEqual(all - gap + 1);
  });

  test("the layout editor's bar and its Windows strip are sheets with an opaque fill, so their words never sit on the backdrop", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await openApp(page);
    const gap = Number.parseFloat(await tokenValue(page, "--pane-gap", "width"));
    const near = (actual: number, expected: number, what: string) => expect(Math.abs(actual - expected), `${what}: ${actual}, expected ${expected}`).toBeLessThanOrEqual(1);
    await page.getByRole("banner").getByRole("button", { name: "Edit layout" }).click();
    const bar = page.getByRole("region", { name: "Layout editor" });
    const strip = page.getByRole("group", { name: "Windows" });
    await expect(strip).toBeVisible();

    const [barBox, stripBox] = [await edges(bar), await edges(strip)];
    near(stripBox.left, gap, "the strip's left edge");
    near(stripBox.right, 1440 - gap, "the strip's right edge");
    near(stripBox.top - barBox.bottom, gap, "the gutter between the editor's bar and the strip");
    for (const sheet of [bar, strip]) {
      const drawn = await sheet.evaluate((element) => {
        const style = getComputedStyle(element);
        return { fill: style.backgroundColor, radius: Number.parseFloat(style.borderTopLeftRadius), edge: Number.parseFloat(style.borderTopWidth), under: Number.parseFloat(style.borderBottomWidth) };
      });
      // An opaque colour is written without an alpha; the glass tints and the washes have one.
      expect(drawn.fill).toMatch(/^rgb\(/);
      expect(drawn.radius).toBeGreaterThan(0);
      // A pane's edge all round, not a rule under a full-width bar.
      expect(drawn.edge).toBeGreaterThan(0);
      expect(drawn.under).toBe(drawn.edge);
    }
  });

  test("below 600 px the session alone is a sheet with the gutter on every side", async ({ page }) => {
    await page.setViewportSize({ width: 560, height: 800 });
    await openApp(page);
    const gap = Number.parseFloat(await tokenValue(page, "--pane-gap", "width"));
    const session = await edges(sheets(page)[1]!);
    expect(Math.abs(session.left - gap)).toBeLessThanOrEqual(1);
    expect(Math.abs(session.right - (560 - gap))).toBeLessThanOrEqual(1);
    expect(Math.abs(session.bottom - (800 - gap))).toBeLessThanOrEqual(1);
  });
});

test.describe("the rail's rows (UIX/3)", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT } });

  test("the selected session carries the wash, a bar and its weight, and the selected layer replaces the wash under the pointer", async ({ page, daemon }) => {
    daemon.sessions = [fakeSession("s1", "Fix the parser"), fakeSession("s2", "Write the changelog")];
    await openApp(page);
    const projects = panel(page, "Projects");
    const selected = projects.locator('button.session-row-main[aria-current="true"]');
    const other = projects.locator("button.session-row-main:not([aria-current])");
    await expect(selected).toContainText("Fix the parser");
    await expect(other).toContainText("Write the changelog");
    // Away from every row, so none is hovered.
    await page.mouse.move(700, 450);
    const paint = (row: Locator) =>
      row.evaluate((element) => ({
        fill: getComputedStyle(element).backgroundColor,
        bar: getComputedStyle(element).boxShadow,
        weight: getComputedStyle(element.querySelector(".name")!).fontWeight,
      }));
    await expect.poll(async () => (await paint(selected)).fill).toBe(await tokenValue(page, "--accent-soft", "background-color"));
    const [here, there] = [await paint(selected), await paint(other)];
    // Never colour alone: a bar and a heavier name as well as the wash.
    expect(here.bar).toContain("inset");
    expect(there.bar).toBe("none");
    expect(Number(here.weight)).toBeGreaterThan(Number(there.weight));

    await selected.hover();
    await expect.poll(async () => (await paint(selected)).fill).toBe(await tokenValue(page, "--selected-hover", "background-color"));
    expect((await paint(selected)).bar).toContain("inset");
  });

  test("a row's ⋯ menu rests where it can be seen, beside the row's time and never over it", async ({ page }) => {
    await openApp(page);
    const projects = panel(page, "Projects");
    const row = projects.locator(".session-row").filter({ hasText: "Fix the parser" });
    const more = row.getByRole("button", { name: "More for Fix the parser" });
    await page.mouse.move(700, 450);
    await expect.poll(() => more.evaluate((button) => getComputedStyle(button).opacity)).toBe(await tokenValue(page, "--opacity-rest", "opacity"));
    expect((await edges(row.locator(".session-ago"))).right).toBeLessThanOrEqual((await edges(more)).left + 0.5);
    // Full under the pointer.
    await row.hover();
    await expect.poll(() => more.evaluate((button) => getComputedStyle(button).opacity)).toBe("1");

    // A project's count sits beside its ⋯ menu too.
    const project = projects.locator(".project-row").filter({ hasText: "demo" });
    await page.mouse.move(700, 450);
    expect((await edges(project.locator(".session-group-count"))).right).toBeLessThanOrEqual((await edges(project.getByRole("button", { name: "More for demo" }))).left + 0.5);
  });

  test("a project's row says its folders in a tooltip, not a native title", async ({ page }) => {
    await openApp(page);
    const project = panel(page, "Projects").getByRole("button", { name: "demo", exact: true });
    await expect(project).not.toHaveAttribute("title", /.*/);
    await project.hover();
    await expect(page.getByRole("tooltip")).toContainText("/work/demo");
  });

  test("a session's row says its place and model in a tooltip, not a native title, and keyboard focus shows it too", async ({ page }) => {
    await openApp(page);
    const row = panel(page, "Projects").locator("button.session-row-main").filter({ hasText: "Fix the parser" });
    await expect(row).not.toHaveAttribute("title", /.*/);
    await row.hover();
    // One fact to a line: the title first, then the status, the place and the rest.
    const lines = page.getByRole("tooltip").locator(".tooltip-line");
    await expect(lines.first()).toHaveText("Fix the parser");
    expect(await lines.count()).toBeGreaterThan(2);

    // Away, then back by keyboard: the row's ⋯ button takes focus, and Shift+Tab steps onto the row.
    await page.mouse.move(700, 450);
    await expect(lines).toHaveCount(0);
    await panel(page, "Projects").getByRole("button", { name: "More for Fix the parser" }).focus();
    await page.keyboard.press("Shift+Tab");
    await expect(row).toBeFocused();
    await expect(lines.first()).toHaveText("Fix the parser");
  });

  // #848: the tooltip of the row under a resting pointer covered the next control and took its click.
  /** Shows the session row's tooltip by hover and waits until it has settled. */
  async function rowTooltip(page: Page) {
    await openApp(page);
    await panel(page, "Projects").locator("button.session-row-main").filter({ hasText: "Fix the parser" }).hover();
    const tip = page.getByRole("tooltip");
    await expect(tip.locator(".tooltip-line").first()).toHaveText("Fix the parser");
    await tip.evaluate((element) => Promise.all(element.getAnimations().map((animation) => animation.finished)));
    return tip;
  }

  /**
   * A point of the tooltip's box (which takes no pointer events, so what lies under it is found) over
   * another control with a tooltip of its own, over one without, or over nothing with a tooltip. The
   * control is marked `data-covered` and records a click as `data-covered-clicks`. Null when there is none.
   */
  const coveredPoint = (page: Page, under: "tipped control" | "control" | "no tooltip") =>
    page.getByRole("tooltip").evaluate((tip, kind) => {
      const box = tip.getBoundingClientRect();
      for (let y = box.top + 3; y < box.bottom - 2; y += 4) {
        for (let x = box.left + 3; x < box.right - 2; x += 4) {
          const element = document.elementFromPoint(x, y);
          const control = element?.closest("button");
          const tipped = element?.closest(".tooltip-anchor") != null;
          if (kind === "no tooltip" ? tipped : !control || control.matches(".session-row-main") || (kind === "tipped control" && !tipped)) continue;
          control?.addEventListener("click", () => control.setAttribute("data-covered-clicks", "1"));
          control?.setAttribute("data-covered", "");
          return { x, y };
        }
      }
      return null;
    }, under);

  test("a session row's tooltip stays while the pointer rests on it", async ({ page }) => {
    const tip = await rowTooltip(page);
    const point = await coveredPoint(page, "no tooltip");
    expect(point, "a point of the tooltip with nothing under it that has a tooltip").not.toBeNull();
    // One move, so no time passes between leaving the row and reaching the tooltip. The wait is longer
    // than the hover delay plus the grace period: staying has no time limit (WCAG 1.4.13), so a slow
    // machine only makes it longer.
    await page.mouse.move(point!.x, point!.y);
    await page.waitForTimeout(700);
    await expect(tip.locator(".tooltip-line").first()).toHaveText("Fix the parser");
  });

  test("a session row's tooltip never takes the press on the control it covers", async ({ page }) => {
    const tip = await rowTooltip(page);
    const point = await coveredPoint(page, "control");
    expect(point, "the tooltip covers a neighbouring control").not.toBeNull();
    await page.mouse.move(point!.x, point!.y);
    await page.mouse.down();
    await page.mouse.up();
    await expect(page.locator("[data-covered]")).toHaveAttribute("data-covered-clicks", "1");
    await expect(tip).toHaveCount(0);
  });

  test("the control seen through a session row's tooltip shows its own tooltip in its place", async ({ page }) => {
    const tip = await rowTooltip(page);
    const point = await coveredPoint(page, "tipped control");
    expect(point, "the tooltip covers a control that has a tooltip").not.toBeNull();
    // The pointer rests on the covered control: after its hover delay its tooltip replaces the row's.
    await page.mouse.move(point!.x, point!.y);
    await expect(tip.locator(".tooltip-line").filter({ hasText: "Fix the parser" })).toHaveCount(0);
    await expect(tip).toHaveCount(1);
  });

  test("in a narrow rail a session's row gives the time's place to its title, and the tooltip says the time", async ({ page, daemon }) => {
    daemon.sessions = [fakeSession("s1", "Fix the parser"), fakeSession("s2", "Write the changelog")];
    await page.setViewportSize({ width: 860, height: 900 });
    await openApp(page);
    const projects = panel(page, "Projects");
    const row = projects.locator("button.session-row-main").filter({ hasText: "Fix the parser" });
    await expect(row.locator(".session-ago")).toBeHidden();
    // The title is whole, not three letters and an ellipsis.
    const name = await row.locator(".name").evaluate((element) => ({ shown: element.clientWidth, needed: element.scrollWidth }));
    expect(name.needed, "the title is cut").toBeLessThanOrEqual(name.shown);
    // The ⋯ menu still sits beside the title, never over it.
    const more = projects.getByRole("button", { name: "More for Fix the parser" });
    expect((await edges(row.locator(".name"))).right).toBeLessThanOrEqual((await edges(more)).left + 0.5);
    await row.hover();
    await expect(page.getByRole("tooltip").locator(".tooltip-line").last()).toHaveText(/^Last active: \S/);

    // Wide again, the row draws the time.
    await page.mouse.move(700, 450);
    await page.setViewportSize({ width: 1440, height: 900 });
    await expect(row.locator(".session-ago")).toBeVisible();
  });
});

test.describe("the session panel's hidden header (UIX/3)", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT } });

  test("Tab from the focus home lands on the panel's ⋯ menu, which shows while it holds focus or is open", async ({ page }) => {
    await openApp(page);
    const session = panel(page, "Session");
    const header = session.locator("> .panel-header");
    const more = session.getByRole("button", { name: "Session options", exact: true }).first();
    /** Whether the button is drawn where a user can see it: a control's size, unclipped, and on top at its centre. */
    const seen = () =>
      more.evaluate((button) => {
        const box = button.getBoundingClientRect();
        const clip = getComputedStyle(button.closest(".panel-header")!).clipPath;
        const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
        return box.width >= 24 && box.height >= 24 && clip === "none" && !!top && button.contains(top);
      });
    expect(await seen(), "at rest the header is hidden").toBe(false);

    // Settings opened from the page and closed again: focus is on the focus home, the session pane.
    await page.keyboard.press("Control+,");
    await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.locator("[data-focus-home]")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(more).toBeFocused();
    // Polled: while the closing dialog still fades out, its picture is what lies on top.
    await expect.poll(seen, "the focused ⋯ menu is not drawn").toBe(true);
    // The bar lies inside the session's pane.
    const [bar, pane] = [await edges(header), await edges(session)];
    expect(bar.left).toBeGreaterThanOrEqual(pane.left);
    expect(bar.right).toBeLessThanOrEqual(pane.right);
    expect(bar.top).toBeGreaterThanOrEqual(pane.top);

    // Open, focus is in the menu and the bar stays; closed and left, it hides again.
    await page.keyboard.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    await expect.poll(seen).toBe(true);
    await page.keyboard.press("Escape");
    await expect(more).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(more).not.toBeFocused();
    await expect.poll(seen).toBe(false);
  });
});

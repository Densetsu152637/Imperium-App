// Every open rail panel exposes useful content. If the rail overflows, bring each panel into
// view without scrolling its own body. Compact empty states still show their items whole or omit them.

import type { BudgetsResult, ResourceSnapshot } from "@imperium/protocol";
import type { Locator, Page } from "@playwright/test";

import { MODEL_TABLE, fakeLocalModels, fakeReview, localModel } from "./fake-data.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const WIDTHS = [1440, 1200, 860];
const HEIGHTS = [900, 700];
const GIB = 1024 ** 3;

const RESOURCES: ResourceSnapshot = {
  taken_at_ms: 0,
  cpu: { total_percent: 12, per_core: [10, 14] },
  memory: { ram_used_bytes: 5 * GIB, ram_total_bytes: 8 * GIB, swap_used_bytes: 0, swap_total_bytes: 0 },
  gpus: [],
  processes: [],
  local_models: [],
  endpoints: [],
  units: [{ class: "command", name: "cargo", session_id: "s1", memory_bytes: GIB, memory_cap_bytes: 4 * GIB, processes: 3, background: true, lingering: false }],
  watchdog_events: [],
};

test.use({ store: { layout: { environment: "env-demo", session: "s1" } } });

const OPEN_BODIES = ".split-column.rail:visible > .split-cell:not(.away) > .panel:not(.collapsed) > .panel-body";

async function revealBody(body: Locator): Promise<void> {
  await body.evaluate((element) => {
    const rail = element.closest<HTMLElement>(".rail");
    if (!rail) return;
    const { top, bottom } = element.getBoundingClientRect();
    const railTop = rail.getBoundingClientRect().top + rail.clientTop;
    if (top < railTop || bottom > railTop + rail.clientHeight) {
      rail.scrollTop += top - railTop;
    }
  });
}

/** Client rectangles include individual rendered lines, including text split over several lines. */
function panelFit(body: Locator, usefulText?: string): Promise<{ whole: boolean; cuts: string[] }> {
  return body.evaluate((element, usefulText) => {
    const result = { whole: false, cuts: [] as string[] };
    const rail = element.closest(".rail");
    if (!rail || element.clientHeight === 0) return result;
    const near = 1;
    type Box = { left: number; top: number; right: number; bottom: number };
    const clientBox = (owner: Element): Box => {
      const box = owner.getBoundingClientRect();
      const left = box.left + owner.clientLeft;
      const top = box.top + owner.clientTop;
      return { left, top, right: left + owner.clientWidth, bottom: top + owner.clientHeight };
    };
    const controls = "button, input, textarea, select, a[href], summary, [role='button'], [role='checkbox'], [role='radio'], [role='switch'], [role='tab'], [role='combobox'], [role='textbox'], [role='slider'], [role='option'], [role^='menuitem']";
    type Piece = { owner: Element; box: Box; label: string };
    const wholeContent: Piece[] = [];
    const cutBorders: Piece[] = [];
    const record = ({ box, owner, label }: Piece, kind: "line" | "control" | "border", useful: boolean) => {
      if (box.right - box.left < 2 || box.bottom - box.top < 2) return;
      let insideRail = true;
      let cutContent = false;
      let cutBodyBorder = false;
      for (let clip: Element | null = kind === "line" ? owner : owner.parentElement; clip; clip = clip === rail ? null : clip.parentElement) {
        const style = getComputedStyle(clip);
        const clipsX = style.overflowX !== "visible";
        const clipsY = style.overflowY !== "visible";
        if (!clipsX && !clipsY) continue;
        const edge = clientBox(clip);
        if ((clipsX && (box.right <= edge.left + near || box.left >= edge.right - near)) ||
            (clipsY && (box.bottom <= edge.top + near || box.top >= edge.bottom - near))) return;
        const along = clipsX && (box.left < edge.left - near || box.right > edge.right + near) &&
          (kind !== "line" || style.textOverflow !== "ellipsis");
        const above = clipsY && box.top < edge.top - near;
        const below = clipsY && box.bottom > edge.bottom + near;
        const across = above || below;
        if (!along && !across) continue;
        if (clip === rail) insideRail = false;
        else if (clip === element && kind === "border" && below && !above && !along) cutBodyBorder = true;
        else cutContent = true;
      }
      if (cutContent) result.cuts.push(label);
      else if (cutBodyBorder) cutBorders.push({ box, owner, label });
      else if (insideRail && (kind === "control" || (kind === "line" && !owner.closest(controls)))) {
        wholeContent.push({ box, owner, label });
        if (useful) result.whole = true;
      }
    };
    const shown = (owner: Element) => getComputedStyle(owner).visibility !== "hidden" && !owner.closest(".visually-hidden, [hidden]");
    for (const owner of element.querySelectorAll("*")) {
      if (!shown(owner)) continue;
      const control = owner.matches(controls);
      const style = getComputedStyle(owner);
      const edged = style.borderTopStyle !== "none" && Number.parseFloat(style.borderTopWidth) > 0 && style.borderTopColor !== "rgba(0, 0, 0, 0)";
      if (control || edged) {
        const label = owner.getAttribute("aria-label") ?? (owner.textContent?.trim().slice(0, 30) || owner.tagName);
        record({ box: owner.getBoundingClientRect(), owner, label }, control ? "control" : "border", usefulText === undefined);
      }
    }
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const owner = node.parentElement;
      const text = node.textContent?.trim();
      if (!owner || !text || !shown(owner)) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const box of range.getClientRects()) {
        record({ box, owner, label: text.slice(0, 30) }, "line", usefulText === undefined || text === usefulText);
      }
    }
    // A flowing border is needed only when keeping the leading boxes whole would hide every
    // line and control. Each such box must actually contain a whole independent item.
    const firstCutBorder = Math.min(...cutBorders.map(({ box }) => box.top));
    const wholeBeforeBorder = wholeContent.some(({ box }) => box.bottom <= firstCutBorder + near);
    for (const { owner, label } of cutBorders) {
      if (wholeBeforeBorder || !wholeContent.some((piece) => owner.contains(piece.owner))) result.cuts.push(label);
    }
    return result;
  }, usefulText);
}

async function expectWholeAtEverySize(page: Page, compactStates = false): Promise<void> {
  for (const width of WIDTHS) {
    for (const height of HEIGHTS) {
      await page.setViewportSize({ width, height });
      const bodies = await page.locator(OPEN_BODIES).all();
      expect(bodies.length, "open panels in the visible rails").toBeGreaterThanOrEqual(9);
      for (const body of bodies) {
        await body.evaluate((element) => { element.scrollTop = 0; });
        const id = await body.getAttribute("id");
        await revealBody(body);
        await expect.poll(async () => (await panelFit(body)).whole, `${width}x${height}: ${id} has a complete line or control`).toBe(true);
        if (!compactStates || await body.locator(":scope > .empty-state, :scope > * > .empty-state").count()) {
          await expect.poll(async () => (await panelFit(body)).cuts, `${width}x${height}: ${id} has no clipped lines or controls`).toEqual([]);
        }
      }
      if (!compactStates) {
        const resources = page.locator('.rail .panel[data-panel="resources"]');
        await revealBody(resources.locator(".panel-body"));
        await expect(resources.getByRole("meter", { name: "CPU" })).toBeInViewport({ ratio: 1 });
        const usage = page.locator('.rail .panel[data-panel="usage"]');
        await revealBody(usage.locator(".panel-body"));
        await expect(usage.getByText("Team budget", { exact: true })).toBeInViewport({ ratio: 1 });
      }
      const preview = page.locator('.rail .panel[data-panel="preview"]');
      await revealBody(preview.locator(".panel-body"));
      await expect(preview.getByRole("textbox", { name: "Preview address" })).toBeInViewport({ ratio: 1 });
      await expect(preview.getByRole("button", { name: "Show", exact: true })).toBeInViewport({ ratio: 1 });
    }
  }
}

test("empty panels show whole lines and whole controls, or leave them out, at every window size", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  await expect(page.locator('.rail .panel[data-panel="agents"] .empty-state-title')).toBeVisible();
  await expectWholeAtEverySize(page, true);
});

test("what comes first shows first: at 1440x900 every empty panel shows its title, and a one-line hint with it", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  for (const [name, title] of [["agents", "No subagents"], ["review", "No review"], ["models", "No model table yet"], ["telemetry", "No models in use"], ["worktrees", "No worktrees"]] as const) {
    await expect(page.locator(`.rail .panel[data-panel="${name}"]`).getByText(title, { exact: true })).toBeInViewport({ ratio: 1 });
  }
  // Nearly 1: an engine may draw a line's box a fraction of a pixel taller than the line's height.
  await expect(page.locator('.rail .panel[data-panel="agents"]').getByText("Subagents appear here when the agent delegates work.")).toBeInViewport({ ratio: 0.95 });
  // Preview's address comes before its empty state.
  await expect(page.locator('.rail .panel[data-panel="preview"]').getByRole("textbox", { name: "Preview address" })).toBeInViewport({ ratio: 1 });
});

test("keyboard focus brings Preview into view in the overflowing rail", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const rail = preview.locator("xpath=../..");
  await expect.poll(() => rail.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  const address = preview.getByRole("textbox", { name: "Preview address" });
  const show = preview.getByRole("button", { name: "Show", exact: true });
  await address.focus();
  await expect(address).toBeFocused();
  await expect(address).toBeInViewport({ ratio: 1 });
  await expect(show).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Tab");
  await expect(show).toBeFocused();
  await expect(show).toBeInViewport({ ratio: 1 });
});

test("focused Preview corrects its rail without scrolling the inner body or workspace", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  await expect(address).not.toBeInViewport({ ratio: 1 });
  const positions = () => preview.evaluate((element) => ({
    body: element.querySelector(".panel-body")!.scrollTop,
    rail: element.closest(".rail")!.scrollTop,
    workspace: element.closest(".workspace")!.scrollTop,
  }));
  const before = await positions();
  await address.evaluate((element) => (element as HTMLInputElement).focus({ preventScroll: true }));
  await expect(address).toBeFocused();
  await expect(address).toBeInViewport({ ratio: 1 });
  await expect(preview.getByRole("button", { name: "Show", exact: true })).toBeInViewport({ ratio: 1 });
  const after = await positions();
  expect(after.rail).toBeGreaterThan(before.rail);
  expect(after.body).toBe(before.body);
  expect(after.workspace).toBe(before.workspace);
});

test("Tab from Preview options exposes the whole entry row", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  await expect(address).not.toBeInViewport({ ratio: 1 });
  await preview.getByRole("button", { name: "Preview options" }).focus();
  await page.keyboard.press("Tab");
  const body = preview.locator(".panel-body");
  if (await body.evaluate((element) => element === document.activeElement)) {
    await page.keyboard.press("Tab");
  }
  await expect(address).toBeFocused();
  await expect(address).toBeInViewport({ ratio: 1 });
  await expect(preview.getByRole("button", { name: "Show", exact: true })).toBeInViewport({ ratio: 1 });
});

test("an overflowing stack keeps its divider resize after reload", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const panel = page.locator('.rail .panel[data-panel="agents"]');
  const cell = panel.locator("xpath=..");
  const rail = cell.locator("xpath=..");
  await expect.poll(() => rail.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeGreaterThan(0);
  const height = () => panel.evaluate((element) => element.getBoundingClientRect().height);
  const before = await height();
  const divider = cell.locator(":scope > .divider-column");
  const box = (await divider.boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + 20, { steps: 5 });
  await page.mouse.up();
  await expect.poll(async () => Math.abs((await height()) - before - 20)).toBeLessThan(1);
  const resized = await height();
  await expect.poll(() => page.evaluate(() => {
    const raw = sessionStorage.getItem("__store.layout");
    return raw ? Object.values<number>(JSON.parse(raw).stackScrollRooms ?? {}).some((room) => room > 0) : false;
  })).toBe(true);
  await page.reload();
  await expect.poll(async () => Math.abs((await height()) - resized)).toBeLessThan(1);
});

test("Preview's address bar is one row and Usage's empty line a title and a hint, whole at 860 px", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 900 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  const show = preview.getByRole("button", { name: "Show", exact: true });
  await expect(address).toBeInViewport({ ratio: 1 });
  await expect(show).toBeInViewport({ ratio: 1 });
  const [field, button] = [(await address.boundingBox())!, (await show.boundingBox())!];
  expect(button.y).toBeLessThan(field.y + field.height);
  expect(button.x).toBeGreaterThanOrEqual(field.x + field.width);
  const usage = page.locator('.rail .panel[data-panel="usage"]');
  await expect(usage.getByText("No budgets yet", { exact: true })).toBeInViewport({ ratio: 0.95 });
  // One line: the hint no longer ends at "Settings →".
  const hint = usage.getByText("Add them in Settings → Budgets.", { exact: true });
  expect(await hint.evaluate((element) => element.getClientRects().length === 1 && element.getBoundingClientRect().height < 2 * Number.parseFloat(getComputedStyle(element).lineHeight))).toBe(true);
});

test("an error beside an empty state is never left out: the body scrolls to it", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  await address.fill("https://example.com");
  await address.press("Enter");
  const alert = preview.getByRole("alert");
  await expect(alert).toBeInViewport({ ratio: 0.95 });
  await expect(address).toBeFocused();
  await expect(address).toBeInViewport({ ratio: 1 });
  // Focus elsewhere: the notice is the only copy of the error, so it is not moved outside the clip.
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).focus();
  const body = page.locator("#panel-body-preview");
  await expect(body).toHaveAttribute("tabindex", "0");
  await body.evaluate((element) => element.scrollTo({ top: element.scrollHeight, behavior: "instant" }));
  await expect.poll(() => body.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
  await alert.scrollIntoViewIfNeeded();
  // Most of it at once: the notice can be a little taller than a stacked panel's body, which then scrolls over it.
  await expect(alert).toBeInViewport({ ratio: 0.8 });
});

test("Preview keeps a focused address and a two-line error in view in a short rail", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  await address.fill("ftp://localhost:5173");
  await address.press("Enter");
  await expect(address).toBeFocused();
  await expect(address).toBeInViewport({ ratio: 1 });

  const message = preview.getByRole("alert").getByText("Only http and https pages can be previewed.");
  await expect(message).toBeInViewport({ ratio: 1 });
  expect(await message.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    const boxes = Array.from(range.getClientRects());
    const scrollBox = element.getBoundingClientRect();
    const panelBox = element.closest(".panel-body")!.getBoundingClientRect();
    const railBox = element.closest(".rail")!.getBoundingClientRect();
    const top = Math.max(0, scrollBox.top, panelBox.top, railBox.top);
    const bottom = Math.min(window.innerHeight, scrollBox.bottom, panelBox.bottom, railBox.bottom);
    return boxes.length === 2 && boxes.every((line) => line.top >= top - 1 && line.bottom <= bottom + 1);
  })).toBe(true);
});

test("releasing a trim preserves existing rail clipping", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 860 });
  await openApp(page);
  const body = page.locator("#panel-body-preview");
  await revealBody(body);
  // Make the resting edge cross a control at a fixed position, independent of the real panel's
  // current wrapping and of the layout reserved for its validation message.
  await body.evaluate((element) => {
    const probe = document.createElement("button");
    probe.textContent = "Trim probe";
    Object.assign(probe.style, { position: "absolute", top: `${element.clientHeight - 12}px`, height: "24px" });
    const tail = document.createElement("div");
    Object.assign(tail.style, { position: "absolute", top: `${element.clientHeight + 80}px`, height: "4px" });
    element.append(probe, tail);
  });
  const geometry = () => body.evaluate((element) => {
    const rail = element.closest<HTMLElement>(".rail")!;
    const bottom = rail.getBoundingClientRect().top + rail.clientTop + rail.clientHeight;
    return {
      clipped: element.getBoundingClientRect().bottom - bottom,
      height: element.clientHeight,
      scroll: rail.scrollTop,
      trim: Number.parseFloat(getComputedStyle(element).marginBottom),
    };
  });
  await expect.poll(async () => (await geometry()).trim).toBeGreaterThan(0);
  await body.evaluate((element) => {
    const rail = element.closest<HTMLElement>(".rail")!;
    const bottom = rail.getBoundingClientRect().top + rail.clientTop + rail.clientHeight;
    rail.scrollBy({ top: element.getBoundingClientRect().bottom - bottom - 12, behavior: "instant" });
  });
  const before = await geometry();
  expect(before.clipped).toBeGreaterThan(8);

  await body.evaluate((element) => element.scrollTo({ top: 40, behavior: "instant" }));
  await expect.poll(async () => (await geometry()).trim).toBe(0);
  const after = await geometry();
  expect(after.clipped).toBeGreaterThanOrEqual(before.clipped - 1);
  expect(after.scroll - before.scroll).toBeGreaterThan(0);
  expect(after.scroll - before.scroll).toBeLessThanOrEqual(after.height - before.height + 1);
});

test("Preview wraps a long invalid address in its alert", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  const invalid = `invalid-${"x".repeat(180)}`;
  await address.fill(invalid);
  await address.press("Enter");
  const alert = preview.getByRole("alert");
  await expect(alert).toContainText(`${invalid} is not a URL. Try http://localhost:5173.`);
  await expect(address).toBeFocused();
  await expect(address).toBeInViewport({ ratio: 1 });
  const message = alert.getByText(/is not a URL/);
  await expect.poll(() => message.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    const bounds = element.getBoundingClientRect();
    const lines = Array.from(range.getClientRects());
    return lines.length > 1 && lines.every((line) => line.left >= bounds.left - 1 && line.right <= bounds.right + 1);
  })).toBe(true);
  const text = alert.getByRole("group", { name: "Preview error text" });
  const transition = await text.evaluate(async (element) => {
    const rail = element.closest<HTMLElement>(".rail")!;
    const body = element.closest<HTMLElement>(".panel-body")!;
    const toolbar = body.querySelector(".preview-bar")!;
    const show = toolbar.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    const railBottom = rail.getBoundingClientRect().top + rail.clientTop + rail.clientHeight;
    rail.scrollBy({ top: toolbar.getBoundingClientRect().bottom - railBottom - 8, behavior: "instant" });
    const clipped = toolbar.getBoundingClientRect().bottom - railBottom;
    const before = { body: body.scrollTop, rail: rail.scrollTop };
    show.focus({ preventScroll: true });
    (element as HTMLElement).focus({ preventScroll: true });
    // Both focus events occur within one task. Observe after the pending toolbar callback.
    await new Promise<void>((done) => requestAnimationFrame(() => done()));
    return { clipped, before, after: { body: body.scrollTop, rail: rail.scrollTop } };
  });
  expect(transition.clipped).toBeGreaterThan(0);
  expect(transition.after).toEqual(transition.before);
  await expect(text).toBeFocused();
  await text.scrollIntoViewIfNeeded();
  await text.press("End");
  await expect.poll(() => text.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
});

test("populated panels expose whole content at every window size", async ({ page, daemon }) => {
  fakeReview(daemon, "s1");
  daemon.models = MODEL_TABLE;
  const local = fakeLocalModels(daemon);
  local.on = true;
  local.runtimeInstalled = true;
  local.models = [localModel("tiny-on", false)];
  const budget = {
    id: "team",
    name: "Team budget",
    scope: "global",
    target: "",
    window: "monthly",
    tokens: 10_000,
    cost_usd: null,
    thresholds: null,
    action: "warn",
  } as const;
  daemon.on("budgets.get", (): BudgetsResult => ({
    settings: { week_start: "monday", month_start_day: 1, thresholds: [], limits: [budget] },
    status: [{
      budget,
      label: budget.name,
      window_start: "2026-12-01",
      window_end: "2027-01-01",
      tokens_used: 2500,
      cost_usd_used: 0,
      share: 0.25,
      alerted: [],
      exceeded: false,
    }],
  }));
  daemon.on("system.resources", () => RESOURCES);
  daemon.on("worktrees.list", () => ({
    worktrees: [
      { path: "/work/demo", repo: "/work/demo", branch: "main", ahead: 0, behind: 0, dirty: false, bytes: 0, bytes_capped: false, main: true, owner: { kind: "external" }, environment_id: "env-demo" },
      { path: "/work/demo-trees/abc", repo: "/work/demo", branch: "imperium/abc", base: "main", ahead: 0, behind: 0, dirty: true, bytes: 12 * 1024 ** 2, bytes_capped: false, main: false, owner: { kind: "session", session_id: "s1" }, environment_id: "env-demo" },
    ],
  }));
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  await expect(page.locator('.rail .panel[data-panel="review"]').getByRole("list", { name: "Changed files" })).toBeAttached();
  await expect(page.locator('.rail .panel[data-panel="usage"]').getByRole("meter", { name: budget.name })).toBeAttached();
  await expect(page.locator('.rail .panel[data-panel="resources"]').getByRole("meter", { name: "CPU" })).toBeAttached();
  await expectWholeAtEverySize(page);

  // Inject a deliberately split control into the populated Resources body. A complete CPU meter
  // above it still satisfies the positive check, so the independent cuts check must reject it.
  const resources = page.locator("#panel-body-resources");
  await revealBody(resources);
  await resources.evaluate((element) => {
    element.focus();
    const probe = document.createElement("button");
    probe.textContent = "Clipped resource control";
    Object.assign(probe.style, { position: "absolute", top: "calc(100% - 12px)", left: "8px", height: "24px" });
    const box = document.createElement("div");
    box.setAttribute("aria-label", "Clipped short box");
    box.textContent = "Short note";
    Object.assign(box.style, {
      position: "absolute", top: "calc(100% - 18px)", right: "8px", height: "24px",
      border: "1px solid currentColor", fontSize: "10px", lineHeight: "12px",
    });
    element.append(probe, box);
  });
  await expect(resources).toBeFocused();
  const clipped = await panelFit(resources);
  expect(clipped.whole).toBe(true);
  expect(clipped.cuts).toEqual(expect.arrayContaining(["Clipped resource control", "Clipped short box"]));
});

test("a watchdog notice taller than the Resources body shows whole lines at rest", async ({ page, daemon }) => {
  const message = "Low memory: the watchdog stopped a background tool after it used more than the available memory. " +
    "The work in its session was interrupted while Imperium freed enough memory for the other running sessions. " +
    "The tool can be started again after more memory becomes available.";
  daemon.on("system.resources", () => ({
    ...RESOURCES,
    watchdog_events: [{ id: 1, at_ms: 0, message }],
  }));
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const body = page.locator("#panel-body-resources");
  const notice = body.getByRole("status").filter({ hasText: message });
  await expect(notice).toBeAttached();
  await revealBody(body);
  expect(await notice.evaluate((element) =>
    element.getBoundingClientRect().height > (element.closest(".panel-body")?.clientHeight ?? Infinity),
  )).toBe(true);
  await expect.poll(() => panelFit(body, message)).toEqual({ whole: true, cuts: [] });
  expect(await body.evaluate((element) => ({ focused: element.matches(":focus-within"), top: element.scrollTop }))).toEqual({
    focused: false,
    top: 0,
  });
});

test.describe("with Approvals in a crowded rail", () => {
  test.use({
    store: {
      layout: {
        arrangement: [
          { id: "left", panels: ["project-list"] },
          { id: "main", panels: ["session"] },
          { id: "right", panels: ["approvals", "agents", "review", "models", "telemetry", "resources", "usage", "worktrees", "preview", "browser"] },
        ],
        environment: "env-demo",
        session: "s1",
      },
    },
  });

  test("the first pending approval shows a complete summary line at rest", async ({ page, daemon }) => {
    const summary = "Push the revised parser and its regression coverage to the review branch.";
    daemon.on("approvals.list", () => ({
      approvals: [{ id: 1, kind: "push", summary, requested_at: "2026-12-26T00:00:00Z" }],
    }));
    await page.setViewportSize({ width: 860, height: 700 });
    await openApp(page);
    const body = page.locator("#panel-body-approvals");
    const card = body.getByRole("group", { name: "Approval request" });
    await expect(card.getByText(summary)).toBeAttached();
    await revealBody(body);
    expect(await card.evaluate((element) =>
      element.getBoundingClientRect().height > (element.closest(".panel-body")?.clientHeight ?? Infinity),
    )).toBe(true);
    await expect.poll(() => panelFit(body, summary)).toEqual({ whole: true, cuts: [] });
    expect(await body.evaluate((element) => ({ focused: element.matches(":focus-within"), top: element.scrollTop }))).toEqual({
      focused: false,
      top: 0,
    });
  });
});

// J18. Forced colours (Windows' high-contrast mode), emulated over J3, J5, J10 and J13: selected
// rows, switches, checkboxes, meters, status dots, the focus ring and the panel editor. Each
// state must differ from its neighbour by a border, an outline or a fill, read from computed
// styles (under forced colours those are the system's colours); the mode is always reduced; a
// screenshot of each end state is saved beside the matrix.
//
// What fails on `experimental` today is listed in KNOWN (fixed in UIX/8): a check listed there
// that passes, or one not listed that fails, fails the run, so the list stays true.
//
// Chromium only: it is what Windows' web view is, and the only engine here that repaints in the
// system's colours (WebKit answers the media query but keeps the page's own colours).

import { mkdirSync } from "node:fs";
import { join } from "node:path";

import type { Locator, Page } from "@playwright/test";

import { MODEL_TABLE } from "./fake-data.ts";
import { expect, test } from "./fixtures.ts";
import { panel, type Journey } from "./journeys/journey.ts";
import { J10, J13, J3, J5 } from "./journeys/index.ts";
import { matrixFolder } from "./matrix.ts";
import { expectReducedTransparency } from "./transparency.ts";

/** The states found alike under forced colours today, by check, each fixed in UIX/8. */
const KNOWN: Record<string, string> = {};

/**
 * What paints an element apart from its text: its background, borders and outline, those of its
 * `::before` and `::after`, and the fill and stroke of a drawn shape. Two states with the same
 * signature look alike in forced colours. `deep` adds the element's descendants, for comparing
 * one control with itself in another state (a switch and its knob); two different elements are
 * compared by themselves alone, since their contents differ anyway.
 */
async function signature(target: Locator, deep = false): Promise<string> {
  return target.evaluate((root, withDescendants) => {
    const parts: string[] = [];
    const paint = (element: Element, pseudo: string): void => {
      const style = getComputedStyle(element, pseudo || null);
      if (pseudo && style.content === "none") return;
      const sides = ["Top", "Right", "Bottom", "Left"].map((side) => {
        const width = style.getPropertyValue(`border-${side.toLowerCase()}-width`);
        const kind = style.getPropertyValue(`border-${side.toLowerCase()}-style`);
        return kind === "none" || Number.parseFloat(width) === 0 ? "-" : `${width} ${kind} ${style.getPropertyValue(`border-${side.toLowerCase()}-color`)}`;
      });
      const outline = style.outlineStyle === "none" || Number.parseFloat(style.outlineWidth) === 0 ? "-" : `${style.outlineWidth} ${style.outlineStyle} ${style.outlineColor}`;
      const shape = element instanceof SVGElement ? `${style.fill} ${style.stroke}` : "-";
      parts.push([pseudo || ".", style.backgroundColor, sides.join(","), outline, shape].join("|"));
    };
    for (const element of withDescendants ? [root, ...root.querySelectorAll("*")].slice(0, 60) : [root]) {
      for (const pseudo of ["", "::before", "::after"]) paint(element, pseudo);
    }
    return parts.join("\n");
  }, deep);
}

type Finding = { id: string; what: string; alike: boolean };

/** Whether two elements (a state and its neighbour) are painted apart. */
async function apart(id: string, what: string, one: Locator, other: Locator): Promise<Finding> {
  return { id, what, alike: (await signature(one)) === (await signature(other)) };
}

/** A control's checked state as it tells assistive technology (`aria-checked`, else `checked`). */
async function checkedState(target: Locator): Promise<string> {
  return target.evaluate((element) => element.getAttribute("aria-checked") ?? String((element as HTMLInputElement).checked));
}

/** Waits, up to two seconds, for `target`'s checked state to differ from `from`; quietly on timeout. */
async function settled(target: Locator, from: string): Promise<void> {
  await expect
    .poll(() => checkedState(target), { timeout: 2_000 })
    .not.toBe(from)
    .catch(() => undefined);
}

/**
 * Whether one element is painted apart before and after `change` (which a second call undoes).
 * A change can land a moment after the click (a setting the daemon saves before the control
 * shows it), so the control's checked state is waited for before it is read, and again after
 * the undo, so the next check starts from the state this one found. The wait is on the state,
 * never on the paint: a state that does not paint apart is still found alike.
 */
async function changes(id: string, what: string, target: Locator, change: () => Promise<void>): Promise<Finding> {
  const state = await checkedState(target);
  const before = await signature(target, true);
  await change();
  await settled(target, state);
  const changed = await checkedState(target);
  const after = await signature(target, true);
  await change();
  await settled(target, changed);
  return { id, what, alike: before === after };
}

/** The focus ring: the control with keyboard focus against itself without it. */
async function focusRing(id: string, page: Page, control: Locator): Promise<Finding> {
  await control.focus();
  // A key press, so the browser shows the ring it keeps for keyboard focus.
  await page.keyboard.press("Shift");
  const focused = await signature(control, true);
  await control.blur();
  return { id, what: "a control with keyboard focus and the same control without", alike: focused === (await signature(control, true)) };
}

type Check = { journey: Journey; findings(page: Page): Promise<Finding[]> };

const CHECKS: Check[] = [
  {
    journey: J3,
    async findings(page) {
      const rows = panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("listitem");
      await expect(rows).toHaveCount(2);
      // The rows' own buttons: the open session's says so with `aria-current`.
      const selected = rows.getByRole("button", { name: /^Working/ });
      const other = rows.getByRole("button", { name: /^Idle/ });
      await expect(selected).toHaveAttribute("aria-current", "true");
      return [
        await apart("J3-selected-row", "the selected session's row and the row beside it", selected, other),
        await apart("J3-status-dot", "the status dot of a working session and of an idle one", rows.getByRole("img", { name: "Working" }), rows.getByRole("img", { name: "Idle" })),
        await focusRing("J3-focus-ring", page, panel(page, "Session").getByRole("button", { name: "Stop" })),
      ];
    },
  },
  {
    journey: J5,
    async findings(page) {
      const cpu = panel(page, "Resources").getByRole("meter", { name: "CPU" });
      await expect(cpu).toHaveAttribute("aria-valuenow", "50");
      return [
        // The filled part of a meter against its track.
        await apart("J5-meter", "a meter's filled part and its track", cpu.locator(":scope > *"), cpu),
        await focusRing("J5-focus-ring", page, panel(page, "Session").getByRole("button", { name: "Stop" })),
      ];
    },
  },
  {
    journey: J10,
    async findings(page) {
      const settings = page.getByRole("dialog", { name: "Settings" });
      const motion = settings.getByRole("switch", { name: "Reduce motion" });
      const accents = settings.getByRole("radiogroup", { name: "Accent" });
      const violet = accents.getByRole("radio", { name: "Violet" });
      const cyan = accents.getByRole("radio", { name: "Cyan" });
      const sections = settings.getByRole("navigation", { name: "Settings sections" });
      let picked = false;
      // The control: two entries in the same state are painted alike, so the signature tells states
      // apart and nothing else.
      const control = await apart("control", "two closed sections", sections.getByRole("button", { name: "General" }), sections.getByRole("button", { name: "Keyboard" }));
      expect(control.alike, "two closed section entries are painted alike").toBe(true);
      return [
        await changes("J10-switch", "a switch on and off", motion, () => motion.click()),
        await changes("J10-accent-choice", "an accent swatch chosen and not", violet, async () => {
          await (picked ? violet : cyan).click();
          picked = !picked;
        }),
        await apart("J10-selected-section", "the open section's entry and the entry beside it", sections.getByRole("button", { name: "Appearance" }), sections.getByRole("button", { name: "General" })),
        await focusRing("J10-focus-ring", page, settings.getByRole("combobox", { name: "Theme" })),
      ];
    },
  },
  {
    journey: J13,
    async findings(page) {
      const session = panel(page, "Session");
      // Checkboxes: the models to compare, in the session's drawer.
      await session.getByRole("button", { name: "Compare models" }).click();
      const box = session.getByRole("region", { name: "Compare models" }).getByRole("checkbox").first();
      const checkbox = await changes("J13-checkbox", "a checkbox ticked and not", box, () => box.click());
      await session.getByRole("region", { name: "Compare models" }).getByRole("button", { name: "Close" }).click();

      // The panel editor: a panel being dragged over another marks where it would land.
      await page.getByRole("banner").getByRole("button", { name: "Edit layout" }).click();
      const bar = page.getByRole("region", { name: "Layout editor" });
      await expect(bar).toBeVisible();
      const from = await panel(page, "Agents").getByRole("heading", { name: "Agents" }).boundingBox();
      const to = await panel(page, "Projects").getByRole("heading", { name: "Projects" }).boundingBox();
      if (!from || !to) throw new Error("no panel headers to drag between");
      const idle = await signature(panel(page, "Projects"), true);
      await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
      await page.mouse.down();
      await page.mouse.move(to.x + to.width / 2, to.y + 2, { steps: 12 });
      // The mark is drawn once the editor has followed the pointer: wait for it rather than read at once.
      let target = idle;
      await expect
        .poll(async () => (target = await signature(panel(page, "Projects"), true)) !== idle, { timeout: 2_000 })
        .toBe(true)
        .catch(() => undefined);
      // Esc drops the drag where it started.
      await page.keyboard.press("Escape");
      await page.mouse.up();
      const editor: Finding = { id: "J13-editor-drop-target", what: "the panel a dragged panel would land above, and the same panel at rest", alike: idle === target };
      await bar.getByRole("button", { name: "Done", exact: true }).click();
      return [checkbox, editor, await focusRing("J13-focus-ring", page, page.getByRole("banner").getByRole("button", { name: "Settings" }))];
    },
  },
];

test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", forcedColors: "active" });

for (const { journey, findings } of CHECKS) {
  test.describe(`J18 over ${journey.id}`, () => {
    test.use({ store: { layout: { environment: "env-demo", session: "s1" }, ...journey.store } });
    test(`J18: forced colours over ${journey.id} (${journey.title})`, async ({ page, daemon, native, browserName }, testInfo) => {
      test.skip(browserName !== "chromium", "only Chromium repaints in the system's colours");
      // Something for the meters to show, and models for the checkboxes; no journey here sets its own.
      daemon.on("system.resources", () => ({
        taken_at_ms: 0,
        cpu: { total_percent: 50, per_core: [50] },
        memory: { ram_used_bytes: 8 * 1024 ** 3, ram_total_bytes: 16 * 1024 ** 3, swap_used_bytes: 0, swap_total_bytes: 0 },
        gpus: [],
        processes: [],
        local_models: [],
        endpoints: [],
      }));
      if (journey !== J3) daemon.models = MODEL_TABLE;
      await journey.run({ page, daemon, native });
      expect(await page.evaluate(() => matchMedia("(forced-colors: active)").matches)).toBe(true);

      const folder = matrixFolder(testInfo, "J18");
      mkdirSync(folder, { recursive: true });
      await page.screenshot({ path: join(folder, `${journey.id}.png`), animations: "disabled", scale: "css" });

      // Always reduced under forced colours, whatever the setting says.
      await expectReducedTransparency(page);

      const found = await findings(page);
      const alike = found.filter((finding) => finding.alike).map((finding) => finding.id);
      for (const id of alike) {
        if (KNOWN[id]) testInfo.annotations.push({ type: "known forced-colours failure", description: `${id} → UIX/8: ${KNOWN[id]}` });
      }
      const known = found.map((finding) => finding.id).filter((id) => id in KNOWN);
      expect(alike, "states that look alike under forced colours (KNOWN lists the ones expected)").toEqual(known);
    });
  });
}

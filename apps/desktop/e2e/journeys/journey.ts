// What a journey is, and the steps they share. A journey is one of the usability journeys of the
// UI plan (J1 to J19) as a function over the page and the fake daemon: `journeys.spec.ts` runs
// each to its end state and then checks that state (accessibility, transparency, the screenshot
// matrix); `forced-colours.spec.ts` runs some again under forced colours.
//
// Journeys select by role and accessible name, never by class, so a restyle does not break them.

import { test, type Locator, type Page } from "@playwright/test";

import type { FakeDaemon } from "../fake-daemon.ts";
import { expect, type NativeCommands } from "../fixtures.ts";

export type JourneyContext = { page: Page; daemon: FakeDaemon; native: NativeCommands };

export type Journey = {
  /** `J3`, as the plan numbers it. */
  id: string;
  title: string;
  /** Local documents that replace the seeded ones (`settings`, `layout`). */
  store?: Record<string, unknown>;
  /** Console errors the journey causes on purpose (a daemon that went away, a refused call). */
  expectedErrors?: RegExp[];
  /** Window sizes the end state is also saved at, after the plan's three (matrix.ts). */
  extraSizes?: { width: number; height: number }[];
  run(context: JourneyContext): Promise<void>;
};

/** Opens the app and waits until it is connected and the loading screen has left. */
export async function openApp(page: Page): Promise<void> {
  await page.goto("/");
  await expect(page.getByRole("banner")).toBeVisible();
  await expect(page.getByRole("status", { name: "Loading Imperium" })).toHaveCount(0);
}

/** A panel, by the name in its header. */
export const panel = (page: Page, name: string): Locator => page.getByRole("region", { name, exact: true });

/**
 * Pixels between the view and the end of the scrolling area that holds `inside`. A wheel turn may
 * still be animating after it returns (WebKit on Linux): poll this for where it ends before reading
 * what is in view.
 */
export const fromScrollEnd = (inside: Locator): Promise<number> =>
  inside.evaluate((element) => {
    let scroller = element.parentElement!;
    while (!/auto|scroll/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement!;
    return Math.round(scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop);
  });

/** The message box of the open session. */
export const messageBox = (page: Page): Locator => panel(page, "Session").getByLabel("Message", { exact: true });

/** Picks `option` in the select named `name` inside `scope`. */
export async function choose(page: Page, scope: Locator, name: string, option: string | RegExp): Promise<void> {
  await scope.getByRole("combobox", { name, exact: true }).click();
  await page.getByRole("listbox", { name, exact: true }).getByRole("option", { name: option }).click();
}

/** Part of a journey's end state that `experimental` does not reach yet, and the stage that fixes it. */
export type Gap = { id: string; stage: string; what: string };

/**
 * The parts of the journeys' end states that fail today, each assigned to the stage of the UI
 * plan that fixes it. `knownGap` runs the check that fails: while it fails the journey goes on
 * (and the run is annotated); once it passes the journey fails until the entry is removed here,
 * so the list cannot go stale.
 */
export const KNOWN_GAPS = {} satisfies Record<string, Gap>;

/** Whether `error` is an assertion that did not hold (Playwright's `expect`), not a broken check. */
function isFailedExpectation(error: unknown): boolean {
  return error instanceof Error && ("matcherResult" in error || /\bexpect\b/.test(error.message));
}

/**
 * Runs a check that is known to fail (see `KNOWN_GAPS`): `check` makes assertions with `expect`,
 * which fail while the gap is open. Any other error (a broken locator, a crashed page) is the
 * check's own and is thrown on.
 */
export async function knownGap(gap: Gap, check: () => Promise<void>): Promise<void> {
  let open = false;
  try {
    await check();
  } catch (error) {
    if (!isFailedExpectation(error)) throw error;
    open = true;
  }
  if (!open) throw new Error(`known gap ${gap.id} (${gap.what}) no longer fails: remove it from KNOWN_GAPS`);
  const description = `${gap.id} → ${gap.stage}: ${gap.what}`;
  const { annotations } = test.info();
  if (!annotations.some((one) => one.description === description)) annotations.push({ type: "known gap", description });
}

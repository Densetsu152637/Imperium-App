// Leaving the end of a transcript in small steps, as a trackpad does and as browsers animate a wheel
// turn: each step is smaller than the distance that still counts as "at the bottom".

import { expect, SETTINGS, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

// The app's own default arrangement in a full-size window, so the transcript has room to scroll.
test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

test("small scroll steps up leave the end of the transcript, and scrolling down follows again", async ({ page, daemon }) => {
  const live = daemon.live("s1");
  await openApp(page);
  const session = panel(page, "Session");
  await messageBox(page).fill("Audit the lexer");
  await session.getByRole("button", { name: "Send" }).click();
  await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
  for (let line = 1; line <= 60; line += 1) live.say(`Finding ${line} of the audit.\n\n`);
  const last = session.getByText("Finding 60 of the audit.");
  await expect(last).toBeInViewport();

  /** Pixels between the view and the end of the transcript. */
  const fromEnd = (): Promise<number> =>
    last.evaluate((finding) => {
      let scroller = finding.parentElement!;
      while (!/auto|scroll/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement!;
      return Math.round(scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop);
    });
  await expect.poll(fromEnd).toBe(0);

  await last.hover();
  for (const distance of [20, 40, 60]) {
    await page.mouse.wheel(0, -20);
    await expect.poll(fromEnd).toBe(distance);
  }
  const jump = session.getByRole("button", { name: /Jump to latest/ });
  await expect(jump).toBeVisible();

  await page.mouse.wheel(0, 200);
  await expect(jump).toHaveCount(0);
  live.say("And one more.");
  await expect(session.getByText("And one more.")).toBeInViewport();
});

test.describe("with Follow new output off", () => {
  test.use({ store: { settings: { ...SETTINGS, autoScroll: false }, layout: { environment: "env-demo", session: "s1" } } });

  test("the reader's place in the middle survives a visit to a subagent's view", async ({ page, daemon }) => {
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Audit the lexer");
    await session.getByRole("button", { name: "Send" }).click();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
    for (let line = 1; line <= 60; line += 1) live.say(`Finding ${line} of the audit.\n\n`);
    live.spawn("t1", "Check the lexer");
    const middle = session.getByText("Finding 30 of the audit.");
    await expect(middle).toBeAttached();

    // To the middle without a gesture up: nothing tells the view to stop following.
    await middle.evaluate((finding) => finding.scrollIntoView({ block: "center" }));
    await expect(middle).toBeInViewport();

    await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ }).first().click();
    await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toHaveCount(0);
    await expect(middle).toBeInViewport();
  });
});

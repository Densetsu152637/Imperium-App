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

test("the row read is still in its place when rows change height after a visit to a subagent's view", async ({ page, daemon }) => {
  const live = daemon.live("s1");
  await openApp(page);
  // As WebKit, which has no scroll anchoring: nothing but the app keeps the reader's place.
  await page.addStyleTag({ content: "* { overflow-anchor: none !important; }" });
  const session = panel(page, "Session");
  await messageBox(page).fill("Audit the lexer");
  await session.getByRole("button", { name: "Send" }).click();
  await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
  for (let line = 1; line <= 60; line += 1) live.say(`Finding ${line} of the audit.\n\n`);
  live.spawn("t1", "Check the lexer");
  const last = session.getByText("Finding 60 of the audit.");
  await expect(last).toBeInViewport();
  await last.hover();
  await page.mouse.wheel(0, -600);
  const jump = session.getByRole("button", { name: /Jump to latest/ });
  await expect(jump).toBeVisible();
  // The wheel's scroll may still be animating: wait for where it ends.
  await expect
    .poll(() =>
      last.evaluate((finding) => {
        let scroller = finding.parentElement!;
        while (!/auto|scroll/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement!;
        return Math.round(scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop);
      }),
    )
    .toBe(600);

  /** Where the top of a finding is within the transcript. */
  const offsetOf = (line: number): Promise<number> =>
    session.getByText(`Finding ${line} of the audit.`).evaluate((finding) => {
      let scroller = finding.parentElement!;
      while (!/auto|scroll/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement!;
      return Math.round(finding.getBoundingClientRect().top - scroller.getBoundingClientRect().top);
    });
  let line = 1;
  while (line < 60 && (await offsetOf(line)) < 0) line += 1;
  const before = await offsetOf(line);

  await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ }).first().click();
  await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toHaveCount(0);
  await expect.poll(() => offsetOf(line)).toBe(before);

  // Rows above the reader get taller only now, as with a late font or picture.
  await page.addStyleTag({ content: ".conversation p { padding-block: 6px !important; }" });
  await expect.poll(() => offsetOf(line)).toBe(before);
  await expect(jump).toBeVisible();

  // The person's own scroll lets the row go: later output does not pull the view back.
  await session.getByText(`Finding ${line} of the audit.`).hover();
  await page.mouse.wheel(0, -100);
  await expect.poll(() => offsetOf(line)).toBe(before + 100);
  live.say("And one more.");
  await expect(session.getByText("And one more.")).toBeAttached();
  await expect.poll(() => offsetOf(line)).toBe(before + 100);
});

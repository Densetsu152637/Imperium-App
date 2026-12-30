// How much of the work a session shows: the levels, their shortcut, and what stays in place.

import type { Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

/** Opens the app on the session and starts a turn. */
async function started(page: Page, daemon: FakeDaemon) {
  const live = daemon.live("s1");
  await openApp(page);
  const session = panel(page, "Session");
  await messageBox(page).fill("Check everything");
  await session.getByRole("button", { name: "Send" }).click();
  await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
  return { live, session };
}

test("twelve commands in a row add one line in Normal, and the last reply stays in view", async ({ page, daemon }) => {
  const { live, session } = await started(page, daemon);
  const lines = session.locator(".tool-group");
  const before = await lines.count();

  live.tool("v0", "run_command", "step 0", "ok");
  live.tool("v1", "run_command", "step 1", "ok");
  const line = lines.last();
  await expect(line).toContainText("Ran 2 commands");
  const height = (await line.boundingBox())!.height;
  for (let i = 2; i < 12; i += 1) live.tool(`v${i}`, "run_command", `step ${i}`, "ok");
  await expect(line).toContainText("Ran 12 commands");
  await expect(lines).toHaveCount(before + 1);
  expect((await line.boundingBox())!.height).toBe(height);
  live.say("All twelve passed.");
  await expect(session.getByText("All twelve passed.")).toBeInViewport();

  const button = line.getByRole("button", { name: /Ran 12 commands/ });
  await expect(button).toHaveAttribute("aria-expanded", "false");
  await button.click();
  await expect(button).toHaveAttribute("aria-expanded", "true");
  await expect(line.getByText("step 11")).toBeVisible();
});

test("Ctrl+O steps through the levels, announces each, and keeps an open approval", async ({ page, daemon }) => {
  const { live, session } = await started(page, daemon);
  live.think("Planning the checks.");
  live.tool("v0", "run_command", "step 0", "ok");
  live.tool("v1", "run_command", "step 1", "ok");
  live.ask(91, "run_command", "npm login");
  const approval = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "npm login" });
  await expect(approval).toBeVisible();
  const thought = session.getByRole("button", { name: /^Thought for/ });
  await expect(thought).toHaveCount(0);
  await expectAccessible(page, "session at Normal");

  for (const level of ["Thinking", "Verbose", "Summary", "Normal"]) {
    await page.keyboard.press("Control+o");
    await expect(session.getByText(`Session output: ${level}`)).toHaveCount(1);
    await expect(approval).toBeVisible();
    await expect(thought).toHaveCount(level === "Thinking" || level === "Verbose" ? 1 : 0);
    if (level === "Summary") await expect(session.locator(".tool-group .tool-line")).toHaveAttribute("aria-expanded", "false");
    await expectAccessible(page, `session at ${level}`);
  }
});

test("at Verbose each call's input and output are open, cut at the limit, and a program counts its failed calls", async ({ page, daemon }) => {
  const { live, session } = await started(page, daemon);
  const run = (callId: string, tool: string, args: object, output: string, ok = true, parent?: string) => {
    live.event({ type: "tool_started", call_id: callId, tool, summary: `call ${callId}`, arguments: JSON.stringify(args), ...(parent ? { parent_call_id: parent } : {}) });
    live.event({ type: "tool_finished", call_id: callId, ok, output, tool });
  };
  run("v0", "run_command", { command: "echo first-input" }, "first-output");
  run("v1", "run_command", { command: "seq" }, Array.from({ length: 40 }, (_, i) => `row-${i + 1}-end`).join("\n"));
  live.event({ type: "tool_started", call_id: "p", tool: "run_script", summary: "call p", arguments: JSON.stringify({ code: "read()" }) });
  run("p:0", "read_file", { path: "inner-input.txt" }, "inner-output", false, "p");
  live.event({ type: "tool_finished", call_id: "p", ok: true, output: "done", tool: "run_script" });
  await expect(session.locator("details.program > summary")).toContainText("1 failed");

  for (const level of ["Thinking", "Verbose"]) {
    await page.keyboard.press("Control+o");
    await expect(session.getByText(`Session output: ${level}`)).toHaveCount(1);
  }
  const first = session.locator("details.tool:not(.program)", { hasText: "call v0" });
  await expect(first.locator("pre").filter({ hasText: "echo first-input" })).toBeVisible();
  await expect(first.locator("pre").filter({ hasText: "first-output" })).toBeVisible();
  const long = session.locator("details.tool:not(.program)", { hasText: "call v1" });
  await expect(long.getByText("row-16-end")).toBeVisible();
  await expect(long.getByText("row-17-end")).toHaveCount(0);
  await expect(long.getByRole("button", { name: "Show more" })).toBeVisible();
  const inner = session.locator("details.program details.tool");
  await expect(inner.locator("pre").filter({ hasText: "inner-input.txt" })).toBeVisible();
  await expect(inner.locator("pre").filter({ hasText: "inner-output" })).toBeVisible();
});

test("changing the level keeps the reading position, and a subagent's view follows it", async ({ page, daemon }) => {
  const { live, session } = await started(page, daemon);
  for (let i = 0; i < 40; i += 1) {
    live.think(`Thought ${i}.`);
    live.tool(`r${i}`, "run_command", `step ${i}`, "ok");
    live.say(`Finding ${i} of the audit.`);
  }
  const last = session.getByText("Finding 39 of the audit.");
  await expect(last).toBeInViewport();
  await last.hover();
  await page.mouse.wheel(0, -200);
  await expect(session.getByRole("button", { name: /Jump to latest/ })).toBeVisible();
  const read = session.getByText("Finding 20 of the audit.");
  await read.evaluate((element) => element.scrollIntoView({ block: "start" }));
  await expect(read).toBeInViewport();
  // The browser's own scroll anchoring would hold the place by itself, and WebKit has none.
  await page.addStyleTag({ content: "* { overflow-anchor: none !important; }" });
  const top = (await read.boundingBox())!.y;
  await page.keyboard.press("Control+o");
  await expect(session.getByText("Session output: Thinking")).toHaveCount(1);
  await expect.poll(async () => Math.abs((await read.boundingBox())!.y - top)).toBeLessThan(2);
  // More rows are drawn now, but nothing arrived.
  await expect(session.getByRole("button", { name: /Jump to latest/ })).toHaveAccessibleName("Jump to latest");

  live.spawn("t1", "Check the lexer");
  live.event({ type: "thinking_delta", text: "Inside the subagent." }, "t1");
  live.event({ type: "thinking_finished", duration_ms: 1_000 }, "t1");
  await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ }).first().click();
  await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toBeVisible();
  await expect(session.getByRole("button", { name: /^Thought for/ })).toBeVisible();
});

test("a session's own choice overrides Settings until it is As in Settings again", async ({ page }) => {
  await openApp(page);
  const session = panel(page, "Session");
  // The footer's button: the panel's own menu has the same name and is hidden at rest.
  await session.getByLabel("Session status").getByRole("button", { name: "Session options", exact: true }).click();
  const options = session.getByRole("group", { name: "Session output" });
  await expect(options.getByRole("radio", { name: /As in Settings/ })).toBeChecked();
  await options.getByRole("radio", { name: /^Verbose/ }).check();
  await expect(session.getByText("Session output: Verbose")).toHaveCount(1);
  await options.getByRole("radio", { name: /As in Settings/ }).check();
  await expect(session.getByText("Session output: Normal")).toHaveCount(1);
});

test("a level change adds its rows while the live transcript is off", async ({ page, daemon }) => {
  const { live, session } = await started(page, daemon);
  live.think("Planning the checks.");
  live.say("Planned.");
  await expect(session.getByText("Planned.")).toBeVisible();
  const transcript = session.locator(".conversation");
  await expect(transcript).toHaveAttribute("aria-live", "polite");
  // What the region was set to each time a thought's row went in.
  await transcript.evaluate((element) => {
    const heard: (string | null)[] = [];
    (window as unknown as { heard: typeof heard }).heard = heard;
    new MutationObserver((records) => {
      const added = records.flatMap((record) => Array.from(record.addedNodes));
      if (added.some((node) => node instanceof Element && node.matches(".thinking"))) heard.push(element.getAttribute("aria-live"));
    }).observe(element, { childList: true });
  });
  await page.keyboard.press("Control+o");
  await expect(session.getByRole("button", { name: /^Thought for/ })).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as { heard: (string | null)[] }).heard)).toEqual(["off"]);
  await expect(transcript).toHaveAttribute("aria-live", "polite");
});

test("reduced motion stops the running mark", async ({ page, daemon }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  const { live, session } = await started(page, daemon);
  live.tool("w0", "run_command", "step 0", "ok");
  live.event({ type: "tool_started", call_id: "w1", tool: "run_command", summary: "step 1", arguments: "{}" });
  const mark = session.locator(".tool-line .spin");
  await expect(mark).toBeVisible();
  expect(await mark.evaluate((element) => getComputedStyle(element).animationName)).toBe("none");
});

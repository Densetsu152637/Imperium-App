// The session column's journeys: J3 to J8, J16 and J19.

import type { Page } from "@playwright/test";

import type {
  PermissionOption,
  PermissionRule,
  SessionAttachParams,
  SessionAttachResult,
  SessionControlParams,
  SessionExportResult,
  SessionFilesResult,
  SessionSearchResult,
  SessionSendParams,
} from "@imperium/protocol";

import { MODEL_TABLE } from "../fake-data.ts";
import { fakeSession } from "../fake-daemon.ts";
import { expect } from "../fixtures.ts";
import { choose, fromScrollEnd, messageBox, openApp, panel, type Journey } from "./journey.ts";
import { standInAudio } from "../voice-standin.ts";

/** J3. New session: pick a model, type, send. End: the first reply streams. */
export const J3: Journey = {
  id: "J3",
  title: "new session: pick a model, type, send",
  async run({ page, daemon }) {
    daemon.models = MODEL_TABLE;
    // The fake daemon names the next session after the one it has.
    const live = daemon.live("s2");
    await openApp(page);

    await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
    const session = panel(page, "Session");
    await expect(session.getByRole("heading", { name: "New session" })).toBeVisible();
    await choose(page, session, "Model", /^sage/);
    await session.getByLabel("First message").fill("Fix the off-by-one in the parser");
    await session.getByRole("button", { name: "Start session" }).click();

    await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo", model: "cloud:sage" }]);
    // The message shows in the transcript (and, once the daemon titles the session, as its title).
    await expect(session.getByText("Fix the off-by-one in the parser").last()).toBeVisible();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
    // The reply arrives in pieces and each shows as it lands.
    live.say("The parser ");
    await expect(session.getByText("The parser", { exact: true })).toBeVisible();
    live.say("drops the last token.");
    await expect(session.getByText("The parser drops the last token.")).toBeVisible();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
  },
};

/** J4. Read while it streams: scroll up, expand a tool group and a thinking row, Jump to latest. End: following again at the end. */
export const J4: Journey = {
  id: "J4",
  title: "read while it streams",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Explain the parser");
    await session.getByRole("button", { name: "Send" }).click();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();

    // Normal hides the thinking: the next level shows it.
    await page.keyboard.press("Control+o");
    await expect(session.getByText("Session output: Thinking")).toBeAttached();

    live.think("The lexer feeds the parser one token at a time.", 2_000);
    live.say("First I read the sources.\n\n");
    live.tool("c1", "read_file", "src/parser.rs", "fn parse() {}");
    live.tool("c2", "read_file", "src/lexer.rs", "fn lex() {}");
    for (let line = 1; line <= 60; line += 1) live.say(`Paragraph ${line} of the explanation.\n\n`);
    await expect(session.getByText("Paragraph 60 of the explanation.")).toBeInViewport();

    // Scrolling up stops following: new output arrives below and the view stays put.
    await session.getByText("Paragraph 60 of the explanation.").hover();
    await page.mouse.wheel(0, -20_000);
    const jump = session.getByRole("button", { name: /Jump to latest/ });
    await expect(jump).toBeVisible();
    const thought = session.getByRole("button", { name: /^Thought for/ });
    await expect(thought).toBeInViewport();
    await thought.click();
    await expect(thought).toHaveAttribute("aria-expanded", "true");
    await expect(session.getByText("The lexer feeds the parser one token at a time.")).toBeVisible();
    const tools = session.getByRole("button", { name: /Read 2 files/ });
    await tools.click();
    await expect(tools).toHaveAttribute("aria-expanded", "true");
    await expect(session.getByText("src/lexer.rs")).toBeVisible();

    live.say("The newest paragraph.\n\n");
    await expect(session.getByText("The newest paragraph.")).not.toBeInViewport();
    await expect(thought).toBeInViewport();

    await jump.click();
    await expect(session.getByText("The newest paragraph.")).toBeInViewport();
    await expect(jump).toHaveCount(0);
    // Following again: what arrives next is in view without scrolling.
    live.say("And one more after the jump.");
    await expect(session.getByText("And one more after the jump.")).toBeInViewport();
  },
};

/**
 * J5. Permissions: Allow once, for the session, Deny, always (a saved rule), and Deny with a
 * comment; then answer one from the Approvals panel. End: each request shows its decision, one
 * asked one time only offered Allow and Deny alone, and an approval leaves its list.
 */
export const J5: Journey = {
  id: "J5",
  title: "permissions and an approval",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    const answered: { id: number; approve: boolean }[] = [];
    daemon.on("approvals.respond", (params) => {
      answered.push(params as { id: number; approve: boolean });
      return { ok: true };
    });
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Run the tests and push");
    await session.getByRole("button", { name: "Send" }).click();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();

    const request = (summary: string) => session.getByRole("group", { name: "Permission request" }).filter({ hasText: summary });
    live.ask(1, "run_command", "cargo test");
    await request("cargo test").getByRole("button", { name: "Allow", exact: true }).click();
    await expect(request("cargo test").getByText("Allowed", { exact: true })).toBeVisible();

    live.ask(2, "run_command", "cargo fmt");
    await request("cargo fmt").getByRole("button", { name: "Always…" }).click();
    await request("cargo fmt").getByRole("button", { name: "Allow for this session" }).click();
    await expect(request("cargo fmt").getByText("Allowed for this session", { exact: true })).toBeVisible();

    live.ask(3, "run_command", "rm -rf target");
    await request("rm -rf target").getByRole("button", { name: "Deny" }).click();
    await expect(request("rm -rf target").getByText("Denied", { exact: true })).toBeVisible();

    // A daemon that says what it offers: the rules it would save are named before they are saved.
    const rules: PermissionRule[] = ["git status", "npm run"].map((pattern) => ({ tool: "run_command", pattern, action: "allow" }));
    const options: PermissionOption[] = ["allow", "allow_always", "allow_and_switch_mode", "deny", "deny_with_comment"];
    live.ask(4, "run_command", "git status && npm run lint", { options, suggested_rules: rules });
    await request("npm run lint").getByRole("button", { name: "Always…" }).click();
    await expect(request("npm run lint").getByRole("button", { name: "Allow for this session" })).toHaveCount(0);
    await request("npm run lint").getByRole("button", { name: "Always allow git status, npm run" }).click();
    await expect(request("npm run lint").getByText("Always allowed", { exact: true })).toBeVisible();

    live.ask(5, "run_command", "npm install left-pad", { options, suggested_rules: rules });
    await request("left-pad").getByRole("button", { name: "Deny with a comment…" }).click();
    await request("left-pad").getByLabel("What should the agent do instead?").fill("Use pnpm");
    await page.keyboard.press("Enter");
    await expect(request("left-pad").getByText("Denied with a comment", { exact: true })).toBeVisible();

    // Asked one time only: this call or no.
    live.ask(6, "run_command", "rm -rf dist", { options: ["allow", "deny"] });
    await expect(request("rm -rf dist").getByRole("button")).toHaveCount(2);
    await request("rm -rf dist").getByRole("button", { name: "Deny" }).click();
    await expect.poll(() => [...live.decisions]).toEqual([
      [1, "allow"],
      [2, "allow_for_session"],
      [3, "deny"],
      [4, { allow_always: { rules } }],
      [5, { deny: { comment: "Use pnpm" } }],
      [6, "deny"],
    ]);

    // An approval (a push) arrives in its own panel and is answered there.
    daemon.notify("approval.requested", { id: 9, kind: "push", summary: "Push fix/parser to origin", requested_at: new Date().toISOString() });
    const approvals = page.getByRole("region", { name: /^Waiting on you \(/ });
    await expect(approvals.getByText("Push fix/parser to origin")).toBeVisible();
    await approvals.getByRole("button", { name: "Allow", exact: true }).click();
    await expect.poll(() => answered).toEqual([{ id: 9, approve: true }]);
    await expect(approvals.getByText("Push fix/parser to origin")).toHaveCount(0);
    // Each answered request keeps its own decision; none offers its buttons again.
    await expect(session.getByRole("group", { name: "Permission request" }).getByRole("button", { name: "Allow", exact: true })).toHaveCount(0);
    await expect(request("rm -rf target")).toContainText("Denied");
    await expect(request("cargo test")).not.toContainText("Answered");
  },
};

/** J6. Queue two messages while it works, edit one, steer one, remove one. End: the queue is empty and the steer shows once in the transcript. */
export const J6: Journey = {
  id: "J6",
  title: "queue, edit, steer, remove",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Refactor the lexer");
    await session.getByRole("button", { name: "Send" }).click();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
    live.say("Working on it.");

    const queueButton = session.getByRole("button", { name: "Queue", exact: true });
    await messageBox(page).fill("Also add a test");
    await queueButton.click();
    await messageBox(page).fill("And update the changelog");
    await queueButton.click();
    const queue = session.getByRole("list", { name: "Queued messages" });
    await expect(queue.getByRole("listitem")).toHaveCount(2);

    // Edit the first, steer it into the running turn, remove the second.
    const first = queue.getByRole("listitem").filter({ hasText: "Also add a test" });
    await first.getByRole("button", { name: "Edit queued message" }).click();
    const editor = queue.getByRole("textbox", { name: "Edit queued message" });
    await editor.fill("Also add a regression test");
    await editor.press("Enter");
    const edited = queue.getByRole("listitem").filter({ hasText: "Also add a regression test" });
    await expect(edited).toBeVisible();
    await edited.getByRole("button", { name: /Steer/ }).click();
    await expect(queue.getByRole("listitem").filter({ hasText: "Also add a regression test" })).toHaveCount(0);
    await expect(session.getByText("Steering…", { exact: true })).toBeVisible();
    await expect(session.getByText("Also add a regression test")).toHaveCount(1);
    await expect(queue.getByRole("listitem")).toHaveCount(1);
    await queue.getByRole("listitem").filter({ hasText: "And update the changelog" }).getByRole("button", { name: "Remove queued message" }).click();

    await expect(queue).toHaveCount(0);
    live.deliverSteering(true);
    await expect(session.getByText("Steered", { exact: true })).toBeVisible();
    await expect(session.getByText("Also add a regression test")).toHaveCount(1);
    await expect(session.getByText("Interrupted by steering")).toBeVisible();
    expect(live.queue).toEqual([]);
  },
};

/** J7. Change model, effort and permission mode mid-session; open the context breakdown. End: the chips show the new values. */
export const J7: Journey = {
  id: "J7",
  title: "model, effort, permission mode, context",
  async run({ page, daemon }) {
    daemon.models = MODEL_TABLE;
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Hello");
    await session.getByRole("button", { name: "Send" }).click();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
    live.say("Hi.");
    live.event({
      type: "context_breakdown",
      model: "fake/model",
      context_window: 100_000,
      method: "exact",
      categories: [
        { key: "system", label: "System prompt", tokens: 1_200 },
        { key: "messages", label: "Messages", tokens: 300 },
      ],
      prompt_tokens: 1_500,
      cached_tokens: 0,
    });
    live.end();
    await expect(session.getByRole("button", { name: "Send" })).toBeVisible();

    await choose(page, session, "Model", /^sage/);
    await expect(session.getByRole("combobox", { name: "Model" })).toHaveText(/sage/);
    await expect(session.getByRole("combobox", { name: "Reasoning effort" })).toBeEnabled();
    await choose(page, session, "Reasoning effort", /^High/);
    await expect(session.getByRole("combobox", { name: "Reasoning effort" })).toHaveText(/High/);
    await choose(page, session, "Permission mode", /^Accept edits/);
    await expect(session.getByRole("combobox", { name: "Permission mode" })).toHaveText(/Accept edits/);
    const controls = daemon.called<SessionControlParams>("session.control");
    // A hosted pick is previewed (a dry run, changing nothing) before it is sent.
    expect(controls[0].dry_run).toBe(true);
    expect(controls[1].dry_run).toBeUndefined();
    expect(controls.map((call) => [call.action, call.model ?? call.effort ?? call.permission_mode])).toEqual([
      ["set_model", "cloud:sage"],
      ["set_model", "cloud:sage"],
      ["set_effort", "high"],
      ["set_permission_mode", "accept_edits"],
    ]);

    // The context button is named by what the last model call used.
    const context = session.getByRole("button", { name: "1.5k / 100.0k" });
    await context.click();
    const breakdown = session.getByRole("region", { name: "Context and outputs" });
    await expect(breakdown.getByRole("heading", { name: "Context window" })).toBeVisible();
    await expect(breakdown.getByText("System prompt")).toBeVisible();
    await expect(context).toHaveAttribute("aria-expanded", "true");
    // The chips keep the new values with the breakdown open.
    await expect(session.getByRole("combobox", { name: "Model" })).toHaveText(/sage/);
    await expect(session.getByRole("combobox", { name: "Reasoning effort" })).toHaveText(/High/);
    await expect(session.getByRole("combobox", { name: "Permission mode" })).toHaveText(/Accept edits/);
  },
};

/** A 1 × 1 PNG, as a pasted screenshot would arrive. */
const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/** Pastes a PNG into the message box, as Ctrl+V with an image on the clipboard does. */
async function pasteImage(page: Page): Promise<void> {
  await messageBox(page).evaluate((box, base64) => {
    const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
    const clipboard = new DataTransfer();
    clipboard.items.add(new File([bytes], "image.png", { type: "image/png" }));
    const paste = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(paste, "clipboardData", { value: clipboard });
    box.dispatchEvent(paste);
  }, PIXEL);
}

/** J8. Attach a file, paste an image, mention a file with @, run a / command, cancel a voice recording. End: chips appear and are removable. */
export const J8: Journey = {
  id: "J8",
  title: "attach, paste, mention, slash command, voice",
  async run({ page, daemon, native }) {
    let attached = 0;
    daemon.on("session.attach", (params): SessionAttachResult => {
      const { name, path } = params as SessionAttachParams;
      const image = name.endsWith(".png");
      attached += 1;
      return {
        attachment: {
          id: `a${attached}`,
          name,
          kind: image ? "image" : "file",
          mime: image ? "image/png" : "text/plain",
          size: 68,
          path: path ?? `/attachments/${name}`,
          copied: !path,
          vision: false,
        },
        vision: false,
      };
    });
    daemon.on(
      "session.files",
      (): SessionFilesResult => ({
        files: [{ path: "/work/demo/src/parser.rs", folder: "/work/demo", relative: "src/parser.rs", directory: false }],
        truncated: false,
      }),
    );
    daemon.on("session.builtin", () => null);
    native.on("plugin:dialog|open", () => ["/work/demo/notes.txt"]);
    await standInAudio(page);
    await openApp(page);
    const session = panel(page, "Session");
    const box = messageBox(page);

    // A / command: the picker lists the built-in ones; choosing one writes it, Enter runs it.
    await box.fill("/in");
    await session.getByRole("listbox", { name: "Commands, skills and MCP prompts" }).getByRole("option", { name: /\/init/ }).click();
    await expect(box).toHaveValue("/init ");
    await box.press("Enter");
    await expect.poll(() => daemon.called("session.builtin")).toEqual([{ session_id: "s1", command: "init" }]);
    await expect(box).toHaveValue("");

    const chips = session.getByRole("list", { name: "Attachments" });
    await session.getByRole("button", { name: "Attach files" }).click();
    await expect(chips.getByRole("listitem").filter({ hasText: "notes.txt" })).toBeVisible();

    await box.focus();
    await pasteImage(page);
    await expect(chips.getByRole("listitem")).toHaveCount(2);

    await box.pressSequentially("see @par");
    await session.getByRole("listbox", { name: "Files to mention" }).getByRole("option", { name: /parser\.rs/ }).click();
    await expect(box).toHaveValue(/@src\/parser\.rs/);
    await expect(chips.getByRole("listitem").filter({ hasText: "parser.rs" })).toBeVisible();
    await expect(chips.getByRole("listitem")).toHaveCount(3);

    // Voice: the button starts a recording (it toggles), Esc
    // throws the recording away; nothing is transcribed.
    const talk = session.getByRole("button", { name: "Talk" });
    await talk.focus();
    await page.keyboard.press("Enter");
    await expect(session.getByRole("button", { name: "Recording: press to transcribe" })).toHaveAttribute("aria-pressed", "true");
    await page.keyboard.press("Escape");
    await expect(talk).toHaveAttribute("aria-pressed", "false");
    expect(daemon.called("voice.transcribe")).toEqual([]);

    // Each chip has its own remove button; removing one leaves the others.
    await chips.getByRole("button", { name: "Remove notes.txt" }).click();
    await expect(chips.getByRole("listitem")).toHaveCount(2);
    await expect(chips.getByRole("listitem").filter({ hasText: "notes.txt" })).toHaveCount(0);
    for (const chip of await chips.getByRole("listitem").all()) await expect(chip.getByRole("button", { name: /^Remove / })).toBeVisible();
  },
};

/** J16. Subagents: open one from the Agents panel, message it, go back with Esc. End: back on the root transcript at the same scroll. */
export const J16: Journey = {
  id: "J16",
  title: "open a subagent, message it, back with Esc",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Audit the lexer");
    await session.getByRole("button", { name: "Send" }).click();
    await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
    for (let line = 1; line <= 60; line += 1) live.say(`Finding ${line} of the audit.\n\n`);
    live.spawn("t1", "Check the lexer");
    live.say("Reading the lexer.", "t1");
    await expect(session.getByText("Finding 60 of the audit.")).toBeInViewport();

    // Read further up, so there is a place to come back to.
    await session.getByText("Finding 60 of the audit.").hover();
    await page.mouse.wheel(0, -600);
    await expect(session.getByRole("button", { name: /Jump to latest/ })).toBeVisible();
    await expect.poll(() => fromScrollEnd(session.getByText("Finding 60 of the audit."))).toBe(600);
    // The findings wholly inside the transcript's scrolling area, read in one step so a transcript
    // that changes meanwhile cannot leave a stale element behind.
    const inView = (): Promise<string[]> =>
      session.getByText(/^Finding \d+ of the audit\.$/).evaluateAll((findings) =>
        findings
          .filter((finding) => {
            let scroller = finding.parentElement;
            while (scroller && !/auto|scroll/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement;
            if (!scroller) return false;
            const box = finding.getBoundingClientRect();
            const area = scroller.getBoundingClientRect();
            return box.top >= area.top && box.bottom <= area.bottom;
          })
          .map((finding) => finding.textContent ?? ""),
      );
    const before = await inView();
    expect(before.length).toBeGreaterThan(0);
    expect(before).not.toContain("Finding 60 of the audit.");

    await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ }).first().click();
    await expect(session.getByRole("navigation", { name: "Breadcrumb" }).getByRole("heading", { name: "Check the lexer" })).toBeVisible();
    await expect(session.getByText("Reading the lexer.")).toBeVisible();
    const agentSteer = { id: "agent-steer", text: "Check string escapes too", steer: true };
    live.event({ type: "queue_changed", messages: [agentSteer] }, "t1");
    await expect(session.getByText("Steering…", { exact: true })).toBeVisible();
    await expect(session.getByText(agentSteer.text)).toHaveCount(1);
    await expect(session.getByRole("list", { name: "Queued messages" })).toHaveCount(0);
    live.event({ type: "queue_changed", messages: [] }, "t1");
    live.event({ type: "steered", id: agentSteer.id, text: agentSteer.text, paused: [], interrupted_model: true }, "t1");
    await expect(session.getByText("Steered", { exact: true })).toBeVisible();
    await expect(session.getByText(agentSteer.text)).toHaveCount(1);
    await expect(session.getByText("Interrupted by steering")).toBeVisible();
    const subagentMessage = "Look at string escapes too";
    const queue = session.getByRole("button", { name: "Queue", exact: true });
    const normalSend = daemon.handler("session.send");
    if (!normalSend) throw new Error("The live session must handle sends");
    await messageBox(page).fill(subagentMessage);

    daemon.fail("session.send", "Subagent cannot accept the message.");
    await queue.click();
    const sendFailure = page.getByRole("alert").filter({ hasText: "Could not send the message to the agent" });
    await expect(sendFailure).toBeVisible();
    await expect(messageBox(page)).toHaveValue(subagentMessage);
    await sendFailure.getByRole("button", { name: "Dismiss" }).click();

    daemon.fail("session.send", "no running agent");
    daemon.fail("session.agent_resume", "Subagent cannot accept a follow-up.");
    await queue.click();
    const resumeFailure = page.getByRole("alert").filter({ hasText: "Could not resume the agent" });
    await expect(resumeFailure).toBeVisible();
    await expect(messageBox(page)).toHaveValue(subagentMessage);
    await resumeFailure.getByRole("button", { name: "Dismiss" }).click();
    expect(daemon.called("session.agent_resume")).toEqual([{ session_id: "s1", agent_id: "t1", text: subagentMessage }]);

    daemon.on("session.send", normalSend);
    await queue.click();
    await expect
      .poll(() => daemon.called<SessionSendParams>("session.send").filter((call) => call.agent_id === "t1").map((call) => call.text))
      .toEqual([subagentMessage, subagentMessage, subagentMessage]);

    await page.keyboard.press("Escape");
    await expect(session.getByRole("heading", { name: "Fix the parser" })).toBeVisible();
    await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toHaveCount(0);
    // The transcript is where it was left, and still not following.
    await expect.poll(inView).toEqual(before);
    await expect(session.getByRole("button", { name: /Jump to latest/ })).toBeVisible();
  },
};

/** J19. Session upkeep: search across sessions, export, archive, delete. End: the session is gone after confirming in an app dialog. */
export const J19: Journey = {
  id: "J19",
  title: "search, export, archive, delete",
  async run({ page, daemon, native }) {
    daemon.sessions = [fakeSession("s1", "Fix the parser"), fakeSession("s2", "Write the changelog")];
    daemon.on(
      "session.search",
      (): SessionSearchResult => ({
        hits: [
          {
            session_id: "s2",
            title: "Write the changelog",
            environment_id: "env-demo",
            archived: false,
            kind: "user",
            event_index: 0,
            at_ms: null,
            snippet: "Write the changelog for 0.2",
            highlights: [{ start: 10, end: 19 }],
            score: 1,
            more: 0,
            semantic: false,
          },
        ],
        semantic: false,
      }),
    );
    daemon.on(
      "session.export",
      (): SessionExportResult => ({ format: "markdown", filename: "fix-the-parser.md", content: "# Fix the parser\n" }),
    );
    native.on("save_export", () => true);
    // The shell asks the daemon to delete, which announces it to every client.
    native.on("session_erase", ({ session }) => {
      daemon.sessions = daemon.sessions.filter((row) => row.session_id !== session);
      daemon.notify("session.deleted", { session_id: session });
      return { erased: true, cancelled: false, reason: null };
    });
    await openApp(page);
    const sessions = panel(page, "Projects");
    const list = sessions.getByRole("list", { name: "Sessions in demo" });
    await expect(list.getByRole("listitem")).toHaveCount(2);

    // Search finds the other session and opens it.
    const search = sessions.getByRole("searchbox", { name: "Search sessions" });
    await search.fill("changelog");
    await sessions.getByRole("list", { name: "Search results" }).getByRole("button", { name: /Write the changelog/ }).click();
    await expect(panel(page, "Session").getByRole("heading", { name: "Write the changelog" })).toBeVisible();
    await sessions.getByRole("button", { name: "Clear search" }).click();

    await sessions.getByRole("button", { name: "More for Fix the parser" }).click();
    await page.getByRole("menuitem", { name: "Export as Markdown" }).click();
    await expect.poll(() => native.calls.filter((call) => call.command === "save_export").map((call) => call.args.filename)).toEqual(["fix-the-parser.md"]);

    await sessions.getByRole("button", { name: "More for Write the changelog" }).click();
    await page.getByRole("menuitem", { name: "Archive", exact: true }).click();
    await expect(list.getByRole("listitem")).toHaveCount(1);

    await sessions.getByRole("button", { name: "More for Fix the parser" }).click();
    await page.getByRole("menuitem", { name: "Delete…" }).click();
    const confirm = page.getByRole("dialog", { name: "Delete session" });
    await expect(confirm.getByRole("heading", { name: "Delete “Fix the parser”?" })).toBeVisible();
    await confirm.getByRole("button", { name: "Delete session", exact: true }).click();
    await expect(confirm).toHaveCount(0);
    await expect(sessions.getByRole("button", { name: /Fix the parser/ })).toHaveCount(0);
    expect(native.calls.filter((call) => call.command === "session_erase").map((call) => call.args.session)).toEqual(["s1"]);
  },
};

import type { Attachment, SessionSendParams } from "@imperium/protocol";

import { BUDGET_EXCEEDED } from "../src/models/budgets.ts";
import { fakeSession, RpcFailure } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

const notes: Attachment = {
  id: "a1", name: "notes.txt", kind: "file", mime: "text/plain", size: 5,
  path: "/attachments/notes.txt", copied: true, vision: false,
};

test("a confirmed budget retry keeps its attachment and its refusal preserves both drafts", async ({ page, daemon }) => {
  // A file picked in the page goes up in chunks (APP-UPLOAD-SERVER).
  daemon.on("session.upload_limit", () => ({ max_bytes: 1024 }));
  daemon.on("session.upload_start", () => ({ upload_id: "u1" }));
  daemon.on("session.upload_chunk", () => ({}));
  daemon.on("session.upload_finish", () => ({ attachment: notes, vision: false }));
  let release = (): void => undefined;
  const held = new Promise<void>((resolve) => (release = resolve));
  const original = "First message";
  const newer = "Second message";
  const refusal = "The confirmed send was refused.";
  daemon.on("session.send", async (raw) => {
    const request = raw as SessionSendParams;
    if (request.confirm_budget) throw new Error(refusal);
    if (request.text === original) await held;
    throw new RpcFailure(BUDGET_EXCEEDED, "Used up", {
      budget_id: "test-budget", action: "ask", message: `Limit for ${request.text}`,
    });
  });

  await openApp(page);
  const session = panel(page, "Session");
  const box = messageBox(page);
  const send = session.getByRole("button", { name: "Send" });
  const chip = session.getByRole("button", { name: "Remove notes.txt" });
  await session.locator('input[type="file"]').setInputFiles({
    name: notes.name, mimeType: notes.mime, buffer: Buffer.from("notes"),
  });
  await expect(chip).toBeVisible();
  await expect.poll(() => daemon.called("session.upload_finish")).toEqual([{ upload_id: "u1" }]);
  expect(daemon.called("session.upload_start")).toEqual([{ session_id: "s1", name: notes.name, size: notes.size }]);
  expect(daemon.called("session.upload_chunk")).toEqual([{ upload_id: "u1", offset: 0, data: Buffer.from("notes").toString("base64") }]);
  await box.fill(original);
  try {
    await send.click();
    await expect.poll(() => daemon.called("session.send")).toHaveLength(1);
    await box.fill(newer);
    await send.click();
    await expect(session.getByText(`A budget is used up: Limit for ${newer}`)).toBeVisible();
  } finally {
    release();
  }

  const question = (text: string) => session.getByRole("status").filter({ hasText: `Limit for ${text}` });
  await expect(question(original)).toBeVisible();
  await question(newer).getByRole("button", { name: "Don't send" }).click();
  await expect(box).toHaveValue(newer);
  expect(daemon.called("session.send")).toHaveLength(2);

  await question(original).getByRole("button", { name: "Send anyway" }).click();
  await expect(page.getByRole("alert").filter({ hasText: "Could not send the message" })).toContainText(refusal);
  const calls = daemon.called<SessionSendParams>("session.send");
  expect(calls).toHaveLength(3);
  expect(calls[0]).toMatchObject({ session_id: "s1", text: original, attachments: [notes] });
  expect(calls[2]).toEqual({ ...calls[0], confirm_budget: true });

  const restore = session.getByRole("button", { name: "Restore failed draft" });
  await expect(restore).toBeDisabled();
  await expect(box).toHaveValue(newer);
  await expect(chip).toHaveCount(0);
  await box.clear();
  await restore.click();
  await expect(box).toHaveValue(original);
  await expect(chip).toBeVisible();
  expect(daemon.called("session.send")).toHaveLength(3);
});

test("a running subagent keeps an unsent draft while the daemon is away", async ({ page, daemon }) => {
  const live = daemon.live("s1");
  await openApp(page);
  live.spawn("t1", "Review the parser");
  await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Review the parser/ }).first().click();
  const session = panel(page, "Session");
  const box = messageBox(page);
  await box.fill("Review error handling too");
  const queue = session.getByRole("button", { name: "Queue", exact: true });
  await expect(queue).toBeEnabled();
  daemon.drop();
  await expect(queue).toBeDisabled();
  await box.press("Enter");
  await expect(box).toHaveValue("Review error handling too");
  expect(daemon.called("session.send")).toEqual([]);
  expect(daemon.called("session.agent_resume")).toEqual([]);
});

test("a late built-in refusal restores the command only in the source session", async ({ page, daemon }) => {
  const first = "Fix the parser";
  const second = "Write the changelog";
  daemon.sessions = [fakeSession("s1", first), fakeSession("s2", second)];
  const command = "/code-review main";
  const attempt = { session_id: "s1", command: "code_review", args: "main" };
  const refusal = "The review command was refused.";
  const newer = "Changelog draft";
  let release = (): void => undefined;
  const held = new Promise<void>((resolve) => (release = resolve));
  daemon.on("session.builtin", async () => {
    await held;
    throw new Error(refusal);
  });

  await openApp(page);
  const session = panel(page, "Session");
  const sessions = panel(page, "Projects").getByRole("list", { name: "Sessions in demo" });
  const box = messageBox(page);
  const send = session.getByRole("button", { name: "Send" });
  const openSession = async (title: string) => {
    await sessions.getByRole("button").filter({ hasText: title }).click();
    await expect(session.getByRole("heading", { name: title, exact: true })).toBeVisible();
  };

  try {
    await expect(session.getByRole("heading", { name: first, exact: true })).toBeVisible();
    await box.fill(command);
    await send.click();
    await expect.poll(() => daemon.called("session.builtin")).toEqual([attempt]);
    await openSession(second);
    await box.fill(newer);
  } finally {
    release();
  }

  await expect(page.getByRole("alert").filter({ hasText: "Could not run the command" })).toContainText(refusal);
  await expect(box).toHaveValue(newer);
  await openSession(first);
  await expect(box).toHaveValue(command);
  expect(daemon.called("session.builtin")).toEqual([attempt]);

  daemon.on("session.builtin", () => null);
  await send.click();
  await expect.poll(() => daemon.called("session.builtin")).toEqual([attempt, attempt]);
  await expect(box).toHaveValue("");
  await openSession(second);
  await expect(box).toHaveValue(newer);
});

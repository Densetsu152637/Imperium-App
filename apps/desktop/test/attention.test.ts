// Which events notify, and how (src/shared/attention.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { deliveryFor, downloadNotice, sessionNotice, updateNotice, type Attention, initiativeNotice, noticeTarget } from "../src/shared/attention.ts";
import type { AppSettings } from "../src/settings/settings.ts";

// The notification fields of DEFAULT_SETTINGS (settings.ts imports React, so is not loaded here).
const defaults = {
  soundOnApproval: true,
  soundOnFinish: false,
  titleBadge: true,
  notifyOnlyInBackground: true,
  notifyApproval: true,
  notifyFinished: true,
  notifyFailed: true,
  notifyBudget: true,
  notifyDownload: true,
  notifyUpdate: true,
  notifyInitiative: true,
} as AppSettings;

const ALL: Attention[] = ["approval", "finished", "failed", "budget", "download", "update", "initiative"];

test("every kind shows a system notification in the background by default", () => {
  for (const kind of ALL) assert.equal(deliveryFor(kind, defaults, false).system, true, kind);
});

test("no system notification while Imperium has focus, unless asked for", () => {
  for (const kind of ALL) assert.equal(deliveryFor(kind, defaults, true).system, false, kind);
  const always = { ...defaults, notifyOnlyInBackground: false };
  for (const kind of ALL) assert.equal(deliveryFor(kind, always, true).system, true, kind);
});

test("each kind follows its own switch", () => {
  assert.equal(deliveryFor("failed", { ...defaults, notifyFailed: false }, false).system, false);
  assert.equal(deliveryFor("finished", { ...defaults, notifyFailed: false }, false).system, true);
  assert.equal(deliveryFor("download", { ...defaults, notifyDownload: false }, false).system, false);
  assert.equal(deliveryFor("update", { ...defaults, notifyUpdate: false }, false).system, false);
  assert.equal(deliveryFor("budget", { ...defaults, notifyBudget: false }, false).system, false);
  assert.equal(deliveryFor("approval", { ...defaults, notifyApproval: false }, false).system, false);
  assert.equal(deliveryFor("initiative", { ...defaults, notifyInitiative: false }, false).system, false);
});

test("sounds and the title badge keep their own settings", () => {
  assert.equal(deliveryFor("approval", defaults, true).sound, true);
  assert.equal(deliveryFor("finished", defaults, false).sound, false);
  assert.equal(deliveryFor("failed", { ...defaults, soundOnFinish: true }, false).sound, true);
  assert.equal(deliveryFor("download", { ...defaults, soundOnFinish: true }, false).sound, false);
  assert.equal(deliveryFor("approval", defaults, false).badge, true);
  assert.equal(deliveryFor("approval", defaults, true).badge, false);
  assert.equal(deliveryFor("update", defaults, false).badge, false);
});

test("session events that need the user notify; others do not", () => {
  const approval = sessionNotice("s1", "Fix CI", "worker-2", { type: "permission_requested", request_id: 1, tool: "shell", summary: "cargo test" });
  assert.deepEqual(approval, { kind: "approval", sessionId: "s1", title: "Fix CI needs approval", body: "cargo test" });
  const question = sessionNotice("s1", "Fix CI", "root", {
    type: "questions_asked",
    request_id: 2,
    questions: [{ question: "Which branch?", options: [], recommended: "" }],
  });
  assert.equal(question?.kind, "approval");
  assert.equal(question?.body, "Which branch?");
  assert.equal(sessionNotice("s1", "Fix CI", "root", { type: "turn_failed", message: "rate limited" })?.kind, "failed");
  assert.equal(sessionNotice("s1", "Fix CI", "worker-2", { type: "turn_failed", message: "x" }), null);
  // Stopped by the user: not a failure.
  assert.equal(sessionNotice("s1", "Fix CI", "root", { type: "turn_failed", message: "x", stopped: "user" }), null);
  assert.equal(sessionNotice("s1", "Fix CI", "root", { type: "turn_failed", message: "x", stopped: "timeout" })?.kind, "failed");
  assert.equal(sessionNotice("s1", "Fix CI", "root", { type: "text_delta", text: "hi" }), null);
  assert.equal(sessionNotice("s1", "Fix CI", "root", { type: "notice", message: "hi" }), null);
});

test("a root turn that completes notifies once as finished", () => {
  const notice = sessionNotice("s1", "Fix CI", "root", {
    type: "turn_completed",
    usage: { input_tokens: 1, output_tokens: 1, cached_tokens: 0 },
    cost_usd: null,
    steps: 1,
  } as never);
  assert.equal(notice?.kind, "finished");
  assert.equal(notice?.sessionId, "s1");
});

test("only finished downloads notify", () => {
  const job = { job_id: "j", model: "llamacpp:Qwen3-8B-Q4_K_M", state: "running" } as never;
  assert.equal(downloadNotice(job), null);
  assert.equal(downloadNotice({ ...(job as object), state: "done" } as never)?.kind, "download");
  assert.equal(downloadNotice({ ...(job as object), state: "failed" } as never), null);
});

test("an update notice names the version", () => {
  assert.match(updateNotice("0.2.0").body, /0\.2\.0/);
});

test("an agent notice without a session opens the agent's page", () => {
  const base = { environment_id: "e1", environment_name: "e", agent_id: "a", agent_name: "A", kind: "blocked", title: "t", body: "b", id: "a.1.0", count: 1, created_at: 1, read: false } as const;
  assert.deepEqual(noticeTarget(initiativeNotice(base), () => true), { environmentId: "e1" });
  assert.deepEqual(noticeTarget(initiativeNotice({ ...base, session_id: "s" }), () => true), { sessionId: "s" });
});

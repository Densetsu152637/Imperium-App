// The Schedules panel's logic (src/schedules/model.ts) and the path its calls take: every one goes
// through the app's own connection. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { ScheduleRow, ScheduleRunRecord, ScheduleTask } from "@imperium/protocol";

import { callGated, GATED_METHODS } from "../src/daemon/userCall.ts";
import { draftOf, fieldsOf, formGrant, grantLines, needingYou, panelState, PERMISSIONS, savable, savedFields, statusText, taskFields } from "../src/schedules/model.ts";

const row = (extra: Partial<ScheduleRow> = {}): ScheduleRow => ({
  id: "t1",
  enabled: true,
  trigger: "every 1d",
  action: "prompt",
  project: "/repo",
  environment: "e",
  next_run: null,
  last_run: null,
  last_ok: null,
  running: false,
  deferred: null,
  problem: null,
  ...extra,
});

const run = (extra: Partial<ScheduleRunRecord> = {}): ScheduleRunRecord => ({ run_id: "t1-1", schedule_id: "t1", status: "needs_you", ...extra });

test("the listing has loading, error, empty and list states", () => {
  assert.equal(panelState(null, null), "loading");
  assert.equal(panelState(null, "refused"), "error");
  assert.equal(panelState([], null), "empty");
  assert.equal(panelState([row()], "late error"), "list");
});

test("a row says when it needs you, waits for approval, is paused or cannot run", () => {
  assert.equal(statusText(row(), [run()], false), "Needs you");
  assert.equal(needingYou([run({ ended_at: "2026-01-01T00:00:00Z" })]).length, 0);
  assert.equal(statusText(row({ approved: false, hash: "aa", problem: "not approved (hash aa)" }), [], false), "Waiting for your approval");
  assert.equal(statusText(row(), [], true), "Paused");
  assert.equal(statusText(row({ problem: "cron is wrong" }), [], false), "Cannot run: cron is wrong");
});

test("a new task starts on auto, full is not offered, and the grant is said in words", () => {
  assert.equal(draftOf().permission, "auto");
  assert.ok(!(PERMISSIONS as string[]).includes("full"));
  const lines = grantLines(fieldsOf({ ...draftOf(undefined, "e"), allow: "read_file\n", folders: "/repo" })).join("\n");
  assert.match(lines, /pauses the run until you answer/);
  assert.match(lines, /read_file/);
  assert.match(lines, /3600 seconds/);
});

test("create, approve and pause-all are made through the app's own connection", async () => {
  const made: string[] = [];
  const bridge = {
    inside: true,
    invoke: async (command: string, args: Record<string, unknown>) => {
      made.push(`${command} ${String(args.method)}`);
      return {};
    },
  };
  const own = { call: () => Promise.reject(new Error("the webview's connection must not be used")) };
  for (const method of ["schedules.create", "schedules.approve", "schedules.kill_switch"] as const) {
    assert.ok(GATED_METHODS.includes(method));
    await callGated(own, method, {}, bridge, "token");
  }
  assert.deepEqual(made, ["runtime_user_call schedules.create", "runtime_user_call schedules.approve", "runtime_user_call schedules.kill_switch"]);
});

test("the review shows every workflow and agent field an approval covers", () => {
  const task = {
    permission: "auto",
    allow: [],
    folders: [],
    budget: {},
    triggers: [],
    worktree: { enabled: false },
    notify: [],
    workflow: { name: "w", args: { goal: "X" }, hosted_strong: true, max_agents: 5, package_hash: "abc123" },
    to_agent: "a1",
  } as unknown as ScheduleTask;
  const shown = taskFields(task).map(([, value]) => value).join("\n");
  for (const value of ['"goal": "X"', "yes", "5", "abc123", "a1"]) assert.ok(shown.includes(value), value);
  assert.ok(grantLines(task).some((line) => line.includes("a1")));
});

test("an emptied folder box and a default mode are sent, so the stored ones do not stay", () => {
  const fields = fieldsOf({ ...draftOf(undefined, "e"), folders: "", mode: "" });
  assert.deepEqual(fields.folders, []);
  assert.equal(fields.clear_mode, true);
});

test("a hosted strong model is named in the grant", () => {
  assert.match(grantLines({ workflow: { name: "std:x", hosted_strong: true } }).join("\n"), /hosted model/);
});

test("the form keeps a workflow task's workflow and says an agent task's grant", () => {
  const draft = { ...draftOf(undefined, "e"), name: "Nightly", prompt: "" };
  const workflow = { workflow: { name: "std:sweep" } };
  assert.ok(savable(draft, workflow));
  assert.ok(!savable(draft));
  assert.ok(!("prompt" in savedFields(draft, workflow)));
  const agent = grantLines(formGrant(draft, { to_agent: "planner" }));
  assert.equal(agent.length, 1);
  assert.match(agent[0], /No new session: agent planner/);
});

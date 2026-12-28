// The Schedules panel: its states (loading, empty, error, paused, needs you), approving what was
// shown, creating by keyboard, and axe.

import type { ScheduleRow, ScheduleTask, ScheduleTaskFields } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { type FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

test.use({
  store: {
    layout: {
      arrangement: [
        { id: "left", panels: ["project-list"] },
        { id: "main", panels: ["session"] },
        { id: "right", panels: ["schedules"] },
      ],
      environment: "env-demo",
      session: "s1",
    },
  },
});

const task = (extra: Partial<ScheduleTask> = {}): ScheduleTask => ({
  id: "t1",
  name: "Nightly <b>audit</b>",
  enabled: true,
  triggers: [{ kind: "every", interval: "1d" }],
  prompt: "Audit the dependencies",
  environment: "env-demo",
  folders: ["/repo"],
  permission: "auto",
  allow: ["read_file"],
  worktree: { enabled: false },
  budget: { seconds: 600 },
  missed: "run_once_on_wake",
  catchup_max: 3,
  overlap: "skip",
  notify: [],
  prefer_quiet: false,
  origin: "agent",
  ...extra,
});

const row = (extra: Partial<ScheduleRow> = {}): ScheduleRow => ({
  id: "t1",
  enabled: true,
  trigger: "every 1d",
  action: "prompt",
  project: "/repo",
  environment: "env-demo",
  next_run: null,
  last_run: null,
  last_ok: null,
  running: false,
  deferred: null,
  problem: null,
  name: "Nightly <b>audit</b>",
  origin: "agent",
  task: task(),
  hash: "aa11",
  approved: false,
  ...extra,
});

const listing = (daemon: FakeDaemon, rows: () => ScheduleRow[], paused = false) =>
  daemon.on("schedules.list", () => ({ schedules: rows(), paused }));

test("loading, then the empty state with one create action", async ({ page, daemon }) => {
  let answer: () => void = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  daemon.on("schedules.list", async () => {
    await held;
    return { schedules: [] };
  });
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await expect(schedules.getByText("Loading schedules")).toBeVisible();
  answer();
  await expect(schedules.getByText("No schedules")).toBeVisible();
  await expect(schedules.getByRole("button", { name: "New schedule" })).toHaveCount(1);
});

test("an error is said, with a way to try again", async ({ page, daemon }) => {
  daemon.fail("schedules.list", "the scheduler is not running");
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await expect(schedules.getByRole("alert")).toContainText("the scheduler is not running");
  await expect(schedules.getByRole("button", { name: "Try again" })).toBeVisible();
});

test("paused, needs you and a read-only configuration row", async ({ page, daemon }) => {
  listing(daemon, () => [row({ approved: true }), row({ id: "nightly", name: undefined, origin: "config", task: undefined, approved: true })], true);
  daemon.on("schedules.history", () => ({ runs: [{ run_id: "t1-1", schedule_id: "t1", status: "needs_you", session_id: "s1", reason: "waiting for your answer" }] }));
  daemon.on("schedules.kill_switch", () => ({ engaged: false, stopped: 0 }));
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await expect(schedules.getByText("All schedules are paused.")).toBeVisible();
  await expect(schedules.getByText("A scheduled run needs you.")).toBeVisible();
  await expect(schedules.getByRole("button", { name: /^Open approval for/ })).toBeVisible();
  await expect(schedules.getByText(/Read-only: change its \[\[schedules\]\] entry/)).toBeVisible();
  // The configuration row itself: an accessible name matches by substring, and "Delete Nightly …" is the agent row's.
  const configured = schedules.getByRole("listitem", { name: "nightly", exact: true });
  await expect(configured.getByRole("button", { name: "Run now" })).toBeVisible();
  await expect(configured.getByRole("button", { name: /^(Delete|Edit|Enable|Disable)\b/ })).toHaveCount(0);
  await schedules.getByRole("button", { name: "Resume" }).click();
  await expect.poll(() => daemon.called("schedules.kill_switch")).toEqual([{ engaged: false }]);
});

test("approve sends the hash that was shown, and a changed task asks again", async ({ page, daemon }) => {
  let current = row();
  listing(daemon, () => [current]);
  daemon.on("schedules.approve", () => ({ task: task() }));
  await openApp(page);
  await panel(page, "Schedules").getByRole("button", { name: /^Review and approve/ }).click();
  const dialog = page.getByRole("dialog", { name: "Approve schedule" });
  // The prompt and the name are text, not markup.
  await expect(dialog.getByText("Audit the dependencies")).toBeVisible();
  await expect(dialog.locator("b")).toHaveCount(0);

  current = row({ hash: "bb22", task: task({ prompt: "Delete everything" }) });
  daemon.notify("schedule.event", { schedule_id: "t1", status: "skipped", session_id: null, summary: "" });
  await expect(dialog.getByText("This task changed after you opened it.")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Approve", exact: true })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Show the new fields" }).click();
  await expect(dialog.getByText("Delete everything")).toBeVisible();
  await dialog.getByRole("button", { name: "Approve", exact: true }).click();
  await expect.poll(() => daemon.called("schedules.approve")).toEqual([{ id: "t1", hash: "bb22" }]);
});

test("the keyboard alone creates a schedule with auto preselected, and the form passes axe", async ({ page, daemon }) => {
  daemon.on("schedules.create", () => ({ task: task() }));
  await openApp(page);
  await panel(page, "Schedules").getByRole("button", { name: "New schedule" }).focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog", { name: "New schedule" });
  const permission = dialog.getByLabel("Permission", { exact: true });
  await expect(permission).toHaveValue("auto");
  await expect(permission.locator('option[value="full"]')).toHaveCount(0);
  await expect(dialog.getByText("It runs no commands.").first()).toBeVisible();
  await expectAccessible(page, "schedules-form");
  await dialog.getByLabel("Name", { exact: true }).focus();
  await page.keyboard.type("Audit");
  await dialog.getByLabel("Prompt", { exact: true }).focus();
  await page.keyboard.type("Audit the dependencies");
  await dialog.getByRole("button", { name: "Create" }).focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => daemon.called<{ task: ScheduleTaskFields }>("schedules.create").map((call) => call.task.permission)).toEqual(["auto"]);
});

test("history opens a run's session; disable, run now, stop and a confirmed delete call the daemon", async ({ page, daemon }) => {
  listing(daemon, () => [row({ approved: true })]);
  daemon.on("schedules.history", () => ({ runs: [{ run_id: "t1-2", schedule_id: "t1", status: "started", session_id: "s1" }] }));
  daemon.on("schedules.enable", () => ({ task: task() }));
  daemon.on("schedules.run", () => ({ started: true }));
  daemon.on("schedules.stop", () => ({ stopped: true }));
  daemon.on("schedules.delete", () => ({}));
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await schedules.getByRole("button", { name: /^History of/ }).click();
  await expect(schedules.getByRole("button", { name: "Open session" })).toBeVisible();
  for (const name of [/^Disable /, /^Run now /, /^Stop /, /^Delete /]) await schedules.getByRole("button", { name }).click();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await expect.poll(() => daemon.called("schedules.delete")).toEqual([{ id: "t1" }]);
  expect(daemon.called("schedules.enable")).toEqual([{ id: "t1", enabled: false }]);
  expect(daemon.called("schedules.run")).toEqual([{ id: "t1" }]);
  expect(daemon.called("schedules.stop")).toEqual([{ run_id: "t1-2" }]);
});

// The screens of docs/journeys/schedules/.

test("a created nightly task shows its next run, and its run opens from the history (SCHD-01, SCHD-02)", async ({ page, daemon }) => {
  let rows: ScheduleRow[] = [];
  let runs: unknown[] = [];
  listing(daemon, () => rows);
  daemon.on("schedules.history", () => ({ runs }));
  daemon.on("schedules.create", () => {
    rows = [row({ approved: true, trigger: "cron 0 2 * * *", next_run: "2099-01-01T02:00:00+00:00" })];
    return { task: task() };
  });
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await schedules.getByRole("button", { name: "New schedule" }).click();
  const dialog = page.getByRole("dialog", { name: "New schedule" });
  await dialog.getByLabel("Name", { exact: true }).fill("Nightly audit");
  await dialog.getByLabel("Prompt", { exact: true }).fill("Audit the dependencies");
  await dialog.getByRole("button", { name: "Create" }).click();
  await expect(schedules.getByText("next 2099-01-01T02:00:00+00:00")).toBeVisible();

  rows = [row({ approved: true, last_run: "2099-01-01T02:00:00+00:00", last_ok: true })];
  runs = [{ run_id: "t1-1", schedule_id: "t1", status: "completed", session_id: "s1" }];
  daemon.notify("schedule.event", { schedule_id: "t1", status: "completed", session_id: "s1", summary: "Done." });
  await expect(schedules.getByText(/^Last run completed/)).toBeVisible();
  await schedules.getByRole("button", { name: /^History of/ }).click();
  await expect(schedules.getByRole("button", { name: "Open session" })).toBeVisible();
});

test("a waiting run shows the call asked about (SCHD-03)", async ({ page, daemon }) => {
  listing(daemon, () => [row({ approved: true, running: true })]);
  daemon.on("schedules.history", () => ({ runs: [{ run_id: "t1-1", schedule_id: "t1", status: "needs_you", session_id: "s1" }] }));
  daemon.on("approvals.list", () => ({
    approvals: [{ id: 7, kind: "tool", summary: "Write made.txt", session_id: "s1", requested_at: "2099-01-01T02:00:00Z" }],
  }));
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await expect(schedules.getByText("Needs you", { exact: true })).toBeVisible();
  await expect(schedules.getByText("Write made.txt")).toBeVisible();
  await expect(schedules.getByRole("button", { name: /^Open approval for/ })).toBeVisible();
});

test("missed and over-budget runs say so in the history (SCHD-04, SCHD-06)", async ({ page, daemon }) => {
  listing(daemon, () => [row({ approved: true })]);
  daemon.on("schedules.history", () => ({
    runs: [
      { run_id: "t1-2", schedule_id: "t1", status: "budget_exceeded", session_id: "s1", reason: "token budget" },
      { run_id: "t1-1", schedule_id: "t1", status: "skipped", session_id: null, reason: "missed while not running" },
    ],
  }));
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await schedules.getByRole("button", { name: /^History of/ }).click();
  const runs = schedules.getByRole("list", { name: /^Runs of/ });
  await expect(runs.getByText(/budget_exceeded.*token budget/)).toBeVisible();
  await expect(runs.getByText(/skipped.*missed while not running/)).toBeVisible();
  await expect(runs.getByRole("button", { name: "Open session" })).toHaveCount(1);
});

test("Pause all stops the schedules and Resume starts them again (SCHD-05)", async ({ page, daemon }) => {
  let paused = false;
  daemon.on("schedules.list", () => ({ schedules: [row({ approved: true })], paused }));
  daemon.on("schedules.kill_switch", (params) => {
    paused = (params as { engaged: boolean }).engaged;
    daemon.notify("schedule.event", { schedule_id: "t1", status: "skipped", session_id: null, summary: "" });
    return { engaged: paused, stopped: 0 };
  });
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await schedules.getByRole("button", { name: "Pause all" }).click();
  await expect(schedules.getByText("All schedules are paused.")).toBeVisible();
  await schedules.getByRole("button", { name: "Resume" }).click();
  await expect(schedules.getByRole("button", { name: "Pause all" })).toBeVisible();
});

test("a deferred run says what it waits for (SCHD-09)", async ({ page, daemon }) => {
  listing(daemon, () => [
    row({ approved: true, running: true, deferred: "do not disturb" }),
    row({ id: "t2", name: "Build", approved: true, running: true, deferred: "hardware busy: gpu profiling" }),
  ]);
  await openApp(page);
  const schedules = panel(page, "Schedules");
  await expect(schedules.getByText("Waiting: do not disturb")).toBeVisible();
  await expect(schedules.getByText("Waiting: hardware busy: gpu profiling")).toBeVisible();
});

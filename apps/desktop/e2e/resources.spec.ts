// The Resources panel's low-memory watchdog events and per-process rows, and the tables of the
// Resources and Worktrees panels in a side column: their actions stay in view and keep their place.

import type { Locator } from "@playwright/test";

import type { ActiveLocalModel, WorktreeInfo } from "@imperium/protocol";

import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

const GIB = 1024 ** 3;

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

test("the Resources panel shows the watchdog's event and each process against its cap", async ({ page, daemon }) => {
  daemon.on("system.resources", () => ({
    taken_at_ms: 0,
    cpu: { total_percent: 0, per_core: [0] },
    memory: { ram_used_bytes: GIB, ram_total_bytes: 8 * GIB, swap_used_bytes: 0, swap_total_bytes: 0 },
    gpus: [],
    processes: [],
    local_models: [],
    endpoints: [],
    units: [{ class: "command", name: "cargo", session_id: "s1", memory_bytes: GIB, memory_cap_bytes: 4 * GIB, processes: 3, background: true, lingering: false }],
    watchdog_events: [{ id: 1, at_ms: 0, message: "Low memory: stopped tool (mcp), which used 2.0 GiB." }],
  }));
  await openApp(page);
  const resources = panel(page, "Resources");
  await expect(resources).toContainText("Low memory: stopped tool (mcp), which used 2.0 GiB.");
  await expect(resources).toContainText("cargo");
  await expect(resources).toContainText("1.0 GiB / 4.0 GiB");
});

const LOADED: ActiveLocalModel = {
  model: "tiny-q4",
  runtime: "llama.cpp",
  placement: "cpu",
  gpu_layers: 0,
  context: 32768,
  pool_tokens: 32768,
  pool_reserved_tokens: 0,
  vram_bytes: 0,
  ram_bytes: 3 * GIB,
  slots: 1,
  slots_in_use: 0,
  queued: 0,
  cpu_pinned: false,
  draft_model: null,
  draft_notice: null,
  claimed: false,
  sessions: [],
  pid: null,
  idle_ms: 60_000,
  unload_in_ms: 240_000,
  can_unload: true,
};

/** Where a control is drawn, to the pixel. */
const place = async (control: Locator): Promise<{ x: number; y: number }> => {
  const box = await control.boundingBox();
  if (!box) throw new Error("the control is not drawn");
  return { x: Math.round(box.x), y: Math.round(box.y) };
};

test("Unload stays where it was pressed while the model unloads, and the row's state says so", async ({ page, daemon }) => {
  daemon.on("system.resources", () => ({
    taken_at_ms: 0,
    cpu: { total_percent: 12, per_core: [10, 14] },
    memory: { ram_used_bytes: 5 * GIB, ram_total_bytes: 8 * GIB, swap_used_bytes: 0, swap_total_bytes: 0 },
    gpus: [],
    processes: [],
    local_models: [LOADED],
    endpoints: [],
    units: [],
    watchdog_events: [],
  }));
  // The unload answers when the test lets it.
  let finish = (): void => {};
  daemon.on("models.unload", () => new Promise((resolve) => (finish = () => resolve({ ok: true }))));
  await openApp(page);
  const resources = panel(page, "Resources");
  // Alone in the column, so the table's rows are in view.
  for (const other of ["Agents", "Review", "Models", "Telemetry", "Usage", "Worktrees", "Preview", "Browser", "Schedules"]) {
    await page.getByRole("button", { name: `Collapse ${other}`, exact: true }).click();
  }
  const unload = resources.getByRole("button", { name: "Unload tiny-q4" });
  await expect(unload).toBeVisible();
  const before = await place(unload);
  await unload.click();
  await expect(resources.getByRole("status").filter({ hasText: "Unloading…" })).toBeVisible();
  await expect(unload).toHaveAttribute("aria-disabled", "true");
  expect(await place(unload)).toEqual(before);
  finish();
  await expect(resources.getByText("Unloading…")).toHaveCount(0);
  expect(await place(unload)).toEqual(before);
});

const tree = (over: Partial<WorktreeInfo>): WorktreeInfo => ({
  path: "/work/demo",
  repo: "/work/demo",
  branch: "main",
  ahead: 0,
  behind: 0,
  dirty: false,
  bytes: 0,
  bytes_capped: false,
  main: true,
  owner: { kind: "external" },
  environment_id: "env-demo",
  ...over,
});

test("in a side column a worktree's reasons run the table's width and its actions stay inside the panel", async ({ page, daemon }) => {
  daemon.on("worktrees.list", () => ({
    worktrees: [
      tree({}),
      tree({ path: "/work/demo-trees/abc", branch: "imperium/abc", base: "main", main: false, bytes: 12 * 1024 ** 2, owner: { kind: "session", session_id: "s1" } }),
    ],
  }));
  await openApp(page);
  const worktrees = panel(page, "Worktrees");
  for (const other of ["Agents", "Review", "Models", "Telemetry", "Resources", "Usage", "Preview", "Browser", "Schedules"]) {
    await page.getByRole("button", { name: `Collapse ${other}`, exact: true }).click();
  }
  const edge = await worktrees.evaluate((element) => element.getBoundingClientRect().right);
  // Every action of every row is inside the panel, not pushed past its edge.
  const actions = worktrees.getByRole("button", { name: /^(Open|Sync…|Merge…|Remove…)$/ });
  await expect(actions).toHaveCount(8);
  for (const action of await actions.all()) {
    const box = (await action.boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(edge);
    await expect(action).toBeInViewport();
  }
  // A reason is a line as wide as the table, not a column of single words: it is one or two lines high.
  const reason = worktrees.getByText("Sync: Nothing new on the base line.");
  await expect(reason).toBeVisible();
  const drawn = await reason.evaluate((element) => {
    const table = element.closest("table")!.getBoundingClientRect();
    const box = element.getBoundingClientRect();
    return { share: box.width / table.width, lines: box.height / Number.parseFloat(getComputedStyle(element).lineHeight) };
  });
  expect(drawn.share).toBeGreaterThan(0.8);
  expect(drawn.lines).toBeLessThan(2.5);
  // What the folded columns said is still in the row.
  await expect(worktrees.getByRole("row", { name: /imperium\/abc/ }).first()).toContainText("Clean");
  await expect(worktrees.getByRole("row", { name: /imperium\/abc/ }).first()).toContainText("Session s1");
});

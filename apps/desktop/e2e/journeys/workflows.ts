// The workflow journeys: start a run by chat, watch it in the Agents panel, stop it and resume it,
// and the two ways it goes wrong.

import type { WorkflowEventParams, WorkflowRun, WorkflowsRunParams } from "@imperium/protocol";

import { expect } from "../fixtures.ts";
import type { FakeDaemon } from "../fake-daemon.ts";
import { messageBox, openApp, panel, type Journey } from "./journey.ts";

const run = (): WorkflowRun => ({
  session_id: "s1",
  workflow: "std:review",
  status: "running",
  phases: [{ name: "Plan", agents: [{ agent_id: "a", label: "plan", profile: "scout", status: "running", tokens: 0 }] }],
  limits: { max_agents: 64, budget_tokens: 2000 },
  hosted_strong: false,
  last_seq: 1,
});

/** Marks `s1` as a workflow run and answers the calls of the run's tree. */
function workflowDaemon(daemon: FakeDaemon, current: { run: WorkflowRun }): void {
  const session = daemon.sessions.find((candidate) => candidate.session_id === "s1");
  if (session) session.workflow = { workflow: current.run.workflow, status: current.run.status };
  daemon.on("workflows.get", () => ({ run: current.run }));
  daemon.on("workflows.stop", () => {
    current.run = { ...current.run, status: "stopped" };
    daemon.notify("workflow.event", event(current.run.last_seq + 1, { type: "run_finished", status: "stopped" }));
    return { stopped: true };
  });
}

const event = (seq: number, body: object) => ({ session_id: "s1", version: 1, seq, ...body }) as WorkflowEventParams;

/** J25. Ask for a workflow in chat, watch its phases, stop it and resume it. */
export const J25: Journey = {
  id: "J25",
  title: "run, watch, stop and resume a workflow",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    const current = { run: run() };
    workflowDaemon(daemon, current);
    daemon.on("workflows.run", () => {
      current.run = { ...current.run, status: "running" };
      return { session_id: "s1" };
    });
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Run the std:review workflow");
    await session.getByRole("button", { name: "Send" }).click();
    live.ask(1, "run_workflow", "Run std:review");
    const request = session.getByRole("group", { name: "Permission request" });
    await request.getByRole("button", { name: "Allow", exact: true }).click();
    await expect(request.getByText("Allowed", { exact: true })).toBeVisible();

    // The Agents panel is open in a new window; its shortcut would hide it.
    const agents = panel(page, "Agents");
    await expect(agents).toBeVisible();
    await expect(agents.getByRole("region", { name: "Phase Plan" })).toBeVisible();
    await agents.getByRole("button", { name: "Stop" }).click();
    await expect(agents.getByText("std:review · stopped")).toBeVisible();

    await agents.getByRole("button", { name: "Resume" }).press("Enter");
    await expect.poll(() => daemon.called<WorkflowsRunParams>("workflows.run")).toEqual([{ workflow: "std:review", resume: "s1" }]);
    await expect(agents.getByText("std:review · running")).toBeVisible();
  },
};

/** J26. A run that fails, and a request and a resume that are refused. */
export const J26: Journey = {
  id: "J26",
  title: "a failed workflow and a refused permission",
  expectedErrors: [/resume refused/],
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    const current = { run: { ...run(), status: "stopped" as const } as WorkflowRun };
    workflowDaemon(daemon, current);
    daemon.on("workflows.run", () => {
      throw new Error("resume refused");
    });
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Run the std:review workflow");
    await session.getByRole("button", { name: "Send" }).click();
    live.ask(1, "run_workflow", "Run std:review");
    const request = session.getByRole("group", { name: "Permission request" });
    await request.getByRole("button", { name: "Deny" }).click();
    await expect(request.getByText("Denied", { exact: true })).toBeVisible();

    // The Agents panel is open in a new window; its shortcut would hide it.
    const agents = panel(page, "Agents");
    await expect(agents).toBeVisible();
    await agents.getByRole("button", { name: "Resume" }).click();
    await expect(agents.getByRole("alert")).toContainText("resume refused");

    daemon.notify("workflow.event", event(2, { type: "run_finished", status: "failed" }));
    await expect(agents.getByText("std:review · failed")).toBeVisible();
    await expect(agents.getByRole("button", { name: "Resume" })).toHaveCount(0);
  },
};

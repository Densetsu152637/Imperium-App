// The panels on the right by default: the open session's agents, review, preview, browser,
// files and terminals, and the daemon's models, telemetry, resources, usage and worktrees.

import { filesMenu } from "../../files/menu.ts";
import type { PanelSpec } from "../../layout/Columns";
import { localEnabled } from "../../models/localModels";
import { AgentsPanel } from "../../panels/AgentsPanel";
import { ApprovalsPanel } from "../../panels/ApprovalsPanel";
import { waitingItems } from "../../sessions/waiting";
import { approvalEffects } from "../../sessions/toolEffects";
import { BrowserPanel } from "../../panels/BrowserPanel";
import { FilesPanel } from "../../panels/FilesPanel";
import { ModelsPanel } from "../../panels/ModelsPanel";
import { PreviewPanel } from "../../panels/PreviewPanel";
import { ResourcesPanel } from "../../panels/ResourcesPanel";
import { ReviewPanel } from "../../panels/ReviewPanel";
import { SchedulesPanel } from "../../panels/SchedulesPanel";
import { TelemetryPanel } from "../../panels/TelemetryPanel";
import { UsagePanel } from "../../panels/UsagePanel";
import { WorktreesPanel } from "../../panels/WorktreesPanel";
import { WorkflowTree } from "../../workflows/WorkflowTree";
import { TerminalPanel } from "../../terminal/TerminalPanel";
import type { PanelCtx } from "./context";

/** Everything waiting for the user's answer, from every session. The id stays `approvals` so
 * saved layouts still load. */
export const approvalsPanel = ({ state, actions, workspace }: PanelCtx): PanelSpec => ({
  id: "approvals",
  title: `Waiting on you (${waitingItems(state.store.sessions, state.data.approvals).length})`,
  body: (
    <ApprovalsPanel
      items={waitingItems(state.store.sessions, state.data.approvals)}
      onOpenSession={actions.selectSession}
      onSessionRespond={actions.respond}
      onSessionAlwaysAllow={actions.alwaysAllow}
      onSessionAnswer={actions.answer}
      toolEffectsOf={state.toolEffectsOf}
      approvals={state.data.approvals}
      onRespond={workspace.respondToApproval}
      onDismiss={workspace.dismissApproval}
      effectsOf={(approval) => approvalEffects(approval, state.toolEffectsOf)}
    />
  ),
});

/** The open session's subagents. */
const agentsPanel = ({ state, actions }: PanelCtx): PanelSpec => {
  const { client } = state;
  const { session, selected, openAgent, viewedTask } = state.store;
  const { showAgent, resumeAgent, cancelAgent, keepAgent } = actions;
  return {
    id: "agents",
    title: "Agents",
    // A workflow run shows its tree; a daemon without workflows never marks a session as one.
    body: session?.summary.workflow ? (
      <WorkflowTree
        key={session.summary.session_id}
        client={client}
        sessionId={session.summary.session_id}
        summary={session.summary}
        openAgent={viewedTask ? openAgent : null}
        onOpen={selected ? (agentId) => showAgent(agentId === openAgent ? null : agentId) : undefined}
      />
    ) : (
      <AgentsPanel
        session={session}
        client={client}
        openAgent={viewedTask ? openAgent : null}
        onOpen={selected ? (agentId) => showAgent(agentId === openAgent ? null : agentId) : undefined}
        onResume={client && selected ? resumeAgent : undefined}
        onCancel={client && selected ? cancelAgent : undefined}
        onRetire={client && selected ? (agentId) => keepAgent(agentId, null) : undefined}
      />
    ),
  };
};

/** The panels about models and the machine. */
const daemonPanels = ({ state, actions }: PanelCtx): PanelSpec[] => {
  const { client, overlays } = state;
  const { modelTable, localModels } = state.data;
  const { setModelDialog, setCloudPicker, openLocalModels } = overlays;
  return [
    { id: "models", title: "Models", body: <ModelsPanel table={modelTable} localOn={localEnabled(localModels)} local={localModels} onOpenLocal={openLocalModels} onConfigure={() => setModelDialog({ tab: "table" })} onAddCloudModel={client && client.daemon?.server !== true ? () => setCloudPicker(true) : undefined} onServer={client?.daemon?.server === true} /> },
    { id: "telemetry", title: "Telemetry", body: <TelemetryPanel sessions={state.store.allSessions} models={modelTable?.models ?? []} /> },
    { id: "resources", title: "Resources", body: <ResourcesPanel client={client} /> },
    { id: "usage", title: "Usage", body: <UsagePanel client={client} /> },
    { id: "worktrees", title: "Worktrees", body: <WorktreesPanel client={client} environmentId={null} onOpen={actions.openWorktree} /> },
  ];
};

/** The right-hand panels, without the mods' own. */
export const sidePanels = (ctx: PanelCtx): PanelSpec[] => {
  const { client } = ctx.state;
  const { session, selected } = ctx.state.store;
  const { files } = ctx;
  return [
    agentsPanel(ctx),
    { id: "review", title: "Review", body: <ReviewPanel session={session} client={client} onOpenSession={ctx.actions.selectSession} /> },
    ...daemonPanels(ctx),
    { id: "preview", title: "Preview", body: <PreviewPanel session={session} /> },
    { id: "browser", title: "Browser", body: <BrowserPanel session={session} client={client} /> },
    { id: "schedules", title: "Schedules", body: <SchedulesPanel client={client} environments={ctx.state.envs.environments} approvals={ctx.state.data.approvals} onOpenSession={ctx.actions.selectSession} /> },
    { id: "files", title: "Files", body: <FilesPanel model={files} client={client} onNewSession={ctx.actions.newSessionView} />, menu: filesMenu(files) },
    { id: "terminal", title: "Terminal", body: <TerminalPanel sessionId={selected} client={client} onNewSession={ctx.actions.newSessionView} /> },
  ];
};

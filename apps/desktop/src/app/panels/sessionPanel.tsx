// The middle panel: a comparison side by side, a subagent's log, the open session, or the
// new-session composer when none is open.

import type { ReactNode } from "react";

import { sessionTitle, type SessionState } from "@imperium/client";

import type { PanelSpec } from "../../layout/Columns";
import { localEnabled, sessionDefault } from "../../models/localModels";
import { AgentView } from "../../panels/AgentView";
import { ComparePanel } from "../../panels/ComparePanel";
import { NewSessionPanel } from "../../panels/NewSessionPanel";
import { PlanReviewContext } from "../../panels/PlanReview";
import { SessionPanel } from "../../panels/SessionPanel";
import { branchRun, comparisonMembers, comparisonOpen } from "../../sessions/branches";
import { inNoProject } from "../../sessions/moveSession";
import { daemonKey } from "../../shared/ConnectionBanner";
import type { PanelCtx } from "./context";

/** A subagent task as the session store lists it. */
type Task = SessionState["tasks"][string];

/** The branches of a comparison, each answering the same message. */
const compareBody = ({ state, actions }: PanelCtx, compareView: string): ReactNode => {
  const { keepBranch, selectSession } = actions;
  const members = comparisonMembers(state.store.allSessions, compareView);
  const message =
    members
      .flatMap((member) => member.entries.filter((entry) => entry.kind === "user"))
      .map((entry) => (entry.kind === "user" ? entry.text : ""))
      .at(-1) ?? "";
  return (
    <ComparePanel
      message={message}
      columns={members.map((member) => ({
        ...branchRun(member, message),
        title: sessionTitle(member),
        worktree: member.summary.worktrees.length > 0,
      }))}
      open={comparisonOpen(members)}
      onKeep={(id) => keepBranch(compareView, id)}
      onKeepAndMerge={(id) => keepBranch(compareView, id, true)}
      onOpen={selectSession}
      onBack={() => state.store.setCompareView(null)}
    />
  );
};

/** A subagent's log in place of its session's transcript. */
const agentBody = ({ state, actions }: PanelCtx, session: SessionState, viewedTask: Task): ReactNode => {
  const { client, status } = state;
  const { runtimeInstall, residency } = state.data;
  const { showAgent, sendToAgent, changeAgentQueued, respond, alwaysAllow, answer, resumeAgent, cancelAgent, keepAgent, askAgent, stopSession } = actions;
  return (
    <AgentView
      key={`${session.summary.session_id}/${viewedTask.taskId}`}
      session={session}
      task={viewedTask}
      onBack={() => showAgent(null)}
      onSend={(text, mode, attachments) => sendToAgent(viewedTask.taskId, text, mode, attachments)}
      onChangeQueued={(id, change) => changeAgentQueued(viewedTask.taskId, id, change)}
      onRespond={respond}
      onAlwaysAllow={inNoProject(session.summary) ? undefined : alwaysAllow}
      onAnswer={answer}
      onResume={client ? resumeAgent : undefined}
      onCancel={client ? cancelAgent : undefined}
      onKeep={client ? keepAgent : undefined}
      onRetire={client ? (agentId) => keepAgent(agentId, null) : undefined}
      onAsk={client ? askAgent : undefined}
      onStop={client ? () => stopSession(true) : undefined}
      client={client}
      offline={status.kind !== "connected"}
      runtimeInstall={runtimeInstall}
      residency={residency}
    />
  );
};

/** The open session: its transcript, composer and header. */
const openSessionBody = ({ state, actions }: PanelCtx, session: SessionState): ReactNode => {
  const { client, status } = state;
  const { sessionsRef, prefill, setCompareView } = state.store;
  const { modelTable, localModels, budgets, runtimeInstall, residency } = state.data;
  const { openLocalModels } = state.overlays;
  const { send, runBuiltin, changeQueued, respond, alwaysAllow, answer, setResumePolicy, resumeNow, stopSession, setModel, setEffort, setSessionMode, setPermissionMode } = actions;
  const { reviewPlan } = actions;
  const { setSessionArchived, searchFocus, budgetPrompts, showAgent, branchFrom, compareModels, selectSession, openMerge, reloadHistory } = actions;
  return (
    <PlanReviewContext.Provider value={reviewPlan}>
      <SessionPanel
        session={session}
        icons={state.envs.icons}
        onSend={send}
        onCommand={runBuiltin}
        onChangeQueued={changeQueued}
        onRespond={respond}
        onAlwaysAllow={inNoProject(session.summary) ? undefined : alwaysAllow}
        onAnswer={answer}
        onSetResumePolicy={setResumePolicy}
        onResumeNow={resumeNow}
        onStop={stopSession}
        models={modelTable?.models ?? []}
        localModels={localModels?.models ?? []}
        localRuntime={localModels?.runtime ?? null}
        onOpenLocalModels={openLocalModels}
        onSetModel={setModel}
        onSetEffort={setEffort}
        onSetSessionMode={setSessionMode}
        onSetPermissionMode={setPermissionMode}
        client={client}
        onUnarchive={() => setSessionArchived(session.summary.session_id, false)}
        budgets={budgets?.status ?? []}
        focusEvent={searchFocus?.sessionId === session.summary.session_id ? searchFocus : null}
        runtimeInstall={runtimeInstall}
        residency={residency}
        toolEffects={state.toolEffectsOf(session.summary.session_id)}
        budgetPrompts={budgetPrompts.filter((prompt) => prompt.sessionId === session.summary.session_id)}
        onOpenAgent={showAgent}
        onBranch={client ? branchFrom : undefined}
        onHandoverReturned={client ? () => void reloadHistory(session.summary.session_id) : undefined}
        onCompare={client ? compareModels : undefined}
        onOpenSession={selectSession}
        onViewComparison={() => setCompareView(session.summary.comparison_id ?? null)}
        onMerge={client ? () => openMerge(session.summary.session_id) : undefined}
        prefill={prefill && prefill.sessionId === session.summary.session_id ? prefill : null}
        titleOf={(id) => (sessionsRef.current[id] ? sessionTitle(sessionsRef.current[id]) : null)}
        offline={status.kind !== "connected"}
      />
    </PlanReviewContext.Provider>
  );
};

/** The new-session composer. */
const newSessionBody = ({ state, actions, workspace }: PanelCtx): ReactNode => {
  const { client, envs } = state;
  const { modelTable, localModels } = state.data;
  const { openLocalModels, setSettingsRequest, setShowSettings } = state.overlays;
  return (
    <NewSessionPanel
      key={daemonKey(state.status)}
      daemon={daemonKey(state.status)}
      environments={envs.environments}
      gitEnvironments={envs.gitEnvironments}
      environmentId={envs.envId}
      onSelectEnvironment={envs.setEnvId}
      models={modelTable?.models ?? []}
      localModels={localModels?.models ?? []}
      localOn={localEnabled(localModels)}
      defaultModel={sessionDefault(localModels)}
      modelsLoaded={modelTable !== null && localModels !== null}
      client={client}
      onCreate={actions.createSession}
      onModelsChanged={workspace.refreshModels}
      onOpenLocalModels={openLocalModels}
      onOpenAgentSettings={() => {
        setSettingsRequest({ section: "config:agents" });
        setShowSettings(true);
      }}
    />
  );
};

/** What the middle panel shows now. */
const sessionBody = (ctx: PanelCtx): ReactNode => {
  const { compareView, allSessions, session, viewedTask } = ctx.state.store;
  if (compareView && comparisonMembers(allSessions, compareView).length > 0) return compareBody(ctx, compareView);
  if (session && viewedTask) return agentBody(ctx, session, viewedTask);
  return session ? openSessionBody(ctx, session) : newSessionBody(ctx);
};

/** The Session panel: the canvas of the workspace. */
export const sessionPanel = (ctx: PanelCtx): PanelSpec => ({ id: "session", title: "Session", focusHome: true, body: sessionBody(ctx) });

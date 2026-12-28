// Every action on sessions, bound to this render's state: what the panels, the command palette
// and the dialogs call. The actions themselves are in the modules beside this one.

import { useState, useSyncExternalStore } from "react";

import { viewTransition } from "@imperium/ui";

import { askAgent, cancelAgent, changeAgentQueued, keepAgent, resumeAgent, sendToAgent, showAgent } from "./agentActions";
import { alwaysAllow, answer, respond, reviewPlan } from "./answers";
import { branchFrom, compareModels, forkImported, keepBranch, openMerge, reloadHistory, runMerge } from "./branching";
import type { Merging, SearchFocus, SessionCtx } from "./context";
import { control, renameSession, resumeNow, setEffort, setModel, setPermissionMode, setResumePolicy, setSessionArchived, setSessionMode, setSessionPinned, stopSession } from "./controls";
import { createSession, eraseAsked, exportSessionTranscript, moveToProject, openSearchHit, openWorktree, selectSession } from "./lifecycle";
import { changeQueued, runBuiltin, send } from "./messaging";
import { createBudgetDecisions } from "./sendAttempts";

/** The session actions and the two pieces of view state they own (the merge dialog, the search hit). */
export type SessionActions = ReturnType<typeof useSessionActions>;

/** What `useSessionActions` takes: the action context without the state it holds itself. */
export type SessionActionInputs = Omit<SessionCtx, "merging" | "setMerging" | "setSearchFocus" | "askSendBudget">;

const messagingActions = (ctx: SessionCtx) => ({
  send: send(ctx),
  runBuiltin: runBuiltin(ctx),
  changeQueued: changeQueued(ctx),
  respond: respond(ctx),
  alwaysAllow: alwaysAllow(ctx),
  answer: answer(ctx),
  reviewPlan: reviewPlan(ctx),
});

const agentActions = (ctx: SessionCtx) => ({
  showAgent: showAgent(ctx),
  sendToAgent: sendToAgent(ctx),
  changeAgentQueued: changeAgentQueued(ctx),
  cancelAgent: cancelAgent(ctx),
  resumeAgent: resumeAgent(ctx),
  keepAgent: keepAgent(ctx),
  askAgent: askAgent(ctx),
});

const controlActions = (ctx: SessionCtx) => ({
  control: control(ctx),
  setSessionPinned: setSessionPinned(ctx),
  renameSession: renameSession(ctx),
  setSessionArchived: setSessionArchived(ctx),
  setResumePolicy: setResumePolicy(ctx),
  resumeNow: resumeNow(ctx),
  stopSession: stopSession(ctx),
  setModel: setModel(ctx),
  setEffort: setEffort(ctx),
  setSessionMode: setSessionMode(ctx),
  setPermissionMode: setPermissionMode(ctx),
});

const lifecycleActions = (ctx: SessionCtx) => ({
  createSession: createSession(ctx),
  openWorktree: openWorktree(ctx),
  eraseAsked: eraseAsked(ctx),
  moveToProject: moveToProject(ctx),
  exportSessionTranscript: exportSessionTranscript(ctx),
  selectSession: selectSession(ctx),
  openSearchHit: openSearchHit(ctx),
  /** Opens the new-session composer in the middle panel. */
  newSessionView: () => viewTransition(() => ctx.setSelected(null)),
  branchFrom: branchFrom(ctx),
  reloadHistory: reloadHistory(ctx),
  forkImported: forkImported(ctx),
  compareModels: compareModels(ctx),
  keepBranch: keepBranch(ctx),
  openMerge: openMerge(ctx),
  runMerge: runMerge(ctx),
});

/** Binds the session actions to this render's state. */
export function useSessionActions(inputs: SessionActionInputs) {
  const [merging, setMerging] = useState<Merging>(null);
  const [searchFocus, setSearchFocus] = useState<SearchFocus>(null);
  const [budgetDecisions] = useState(() => createBudgetDecisions());
  const budgetPrompts = useSyncExternalStore(budgetDecisions.subscribe, budgetDecisions.read);
  const ctx: SessionCtx = { ...inputs, merging, setMerging, setSearchFocus, askSendBudget: budgetDecisions.ask };
  return {
    ...messagingActions(ctx),
    ...agentActions(ctx),
    ...controlActions(ctx),
    ...lifecycleActions(ctx),
    budgetPrompts,
    merging,
    setMerging,
    searchFocus,
  };
}

// Everything the window is made of, in the order it is set up: the state, the daemon link, the
// actions, the panels and where they are placed, and the wiring to the palette and the keyboard.

import { useFiles } from "../files/useFiles.ts";
import { approvalCounts } from "../sessions/approvals";
import { useTour } from "../tour/useTour";
import { workspacePlacement } from "./layout/placement";
import { panelSet } from "./panels/panelSet";
import { useSessionActions, type SessionActionInputs } from "./sessions/useSessionActions";
import { useAppState, type AppState } from "./useAppState";
import { useDaemonLink, type DaemonLink } from "./useDaemonLink";
import { useAttention } from "./wiring/useAttention";
import { useWorkspaceWiring } from "./wiring/useWorkspaceWiring";
import { workspaceActions } from "./workspaceActions";
import { requestSettingsClose } from "../settings/closeGuard";

/** The window as its views take it. */
export type AppModel = ReturnType<typeof useAppModel>;

/** What the session actions read and write of the window's state. */
const sessionInputs = ({ client, store, envs, data, overlays, failures, confirm }: AppState, known: DaemonLink["known"]): SessionActionInputs => ({
  client,
  selected: store.selected,
  sessions: store.sessions,
  sessionsRef: store.sessionsRef,
  known,
  environments: envs.environments,
  modelTable: data.modelTable,
  localModels: data.localModels,
  deleting: overlays.deleting,
  setSessions: store.setSessions,
  setSelected: store.setSelected,
  setAgentView: store.setAgentView,
  setCompareView: store.setCompareView,
  setPrefill: store.setPrefill,
  setEnvId: envs.setEnvId,
  confirm,
  report: failures.report,
  fail: failures.fail,
});

/** The tour, which closes the windows over the workspace when it starts. */
const useAppTour = ({ settingsModel, isDetached, client, overlays }: AppState, approvalsWaiting: boolean) =>
  useTour({
    settings: settingsModel.settings,
    isDetached,
    connected: !!client,
    approvalsWaiting,
    changeSettings: settingsModel.changeSettings,
    closeWindows: () => {
      requestSettingsClose(() => overlays.setShowSettings(false));
      overlays.setShowExtensions(false);
      overlays.setInstalledModal(null);
    },
  });

/** Sets the window up. The hooks run in a fixed order, which is the order their effects run in. */
export function useAppModel() {
  const state = useAppState();
  const link = useDaemonLink(state);
  const workspace = workspaceActions(state);
  const actions = useSessionActions(sessionInputs(state, link.known));
  // An approval waiting is never held up by the tour (useTour).
  const approvals = approvalCounts(state.data.approvals, state.store.sessions);
  const approvalsWaiting = approvals.waiting > 0;
  const tour = useAppTour(state, approvalsWaiting);
  link.selectRef.current = actions.selectSession;
  useAttention(state, actions.selectSession);
  const { layout, overlays } = state;
  // The Files panel's state lives here so its header menu and the palette reach the open file.
  const files = useFiles({ session: state.store.session, client: state.client, active: !layout.shape.hidden.includes("files") || !!layout.detached.files });
  const panels = panelSet({ state, link, actions, workspace, files });
  const placement = workspacePlacement({ panels, layout, approvalsListed: approvals.listed, editingLayout: overlays.editingLayout });
  useWorkspaceWiring({ state, actions, workspace, panels, startTour: tour.startTour });
  return { state, link, workspace, actions, tour, panels, placement, approvalsListed: approvals.listed, approvalsWaiting };
}

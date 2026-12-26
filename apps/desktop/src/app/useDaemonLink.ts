// The window's link to the daemon and to its own saved state: the start-up effects, the
// connection, what is remembered between runs, and the mods that run in this window.

import { useMemo, useRef } from "react";

import { snapshotSessions } from "@imperium/client";

import { environmentById } from "../environments/byId";
import { useMainContextMods } from "../mods/MainContextHost";
import { markModSwitch } from "../mods/switchGuard";
import { modEnabled } from "../settings/settings";
import { useDaemon } from "../shared/DaemonControl";
import { emitPanelEvent } from "../shared/panelWindows";
import type { ConnectionSinks } from "./connection/sinks";
import { useAutoConnect, useConnection } from "./connection/useConnection";
import type { AppState } from "./useAppState";
import { useHiddenModelsSync } from "./useDaemonData";
import { usePersistence } from "./usePersistence";
import { useWindowLifecycle } from "./useWindowLifecycle";

/** The connection, the daemon's control, and the mods hosted in this window. */
export type DaemonLink = ReturnType<typeof useDaemonLink>;

/** The setters and refs of the window's state that a connection fills in. */
const connectionSinks = ({ isDetached, modBus, settingsModel, store, envs, overlays, data, failures, folderIconsRef }: AppState): ConnectionSinks => ({
  isDetached,
  modBus,
  settingsRef: settingsModel.settingsRef,
  sessionsRef: store.sessionsRef,
  folderIconsRef,
  failureMemory: failures.failureMemory,
  setSessions: store.setSessions,
  setSelected: store.setSelected,
  setAgentView: store.setAgentView,
  setDeleting: overlays.setDeleting,
  setApprovals: data.setApprovals,
  setBudgets: data.setBudgets,
  setFailureToasts: failures.setFailureToasts,
  setEnvironments: envs.setEnvironments,
  setGitEnvironments: envs.setGitEnvironments,
  setEnvId: envs.setEnvId,
  setRuntimeInstall: data.setRuntimeInstall,
  setResidency: data.setResidency,
  setModelTable: data.setModelTable,
  setLocalModels: data.setLocalModels,
  setMods: data.setMods,
});

/** What a detached window copies from the main window's layout as it changes. */
const selectionFollower = ({ envs, store }: AppState) => ({ setEnvId: envs.setEnvId, setSelected: store.setSelected });

/** Connects the window: runs its start-up effects, opens the daemon connection and keeps the saved state current. */
export function useDaemonLink(state: AppState) {
  const { settingsModel, isDetached, status, client, store, envs, layout, data, modBus } = state;
  const { settings } = settingsModel;
  // Keys such as Ctrl+, and Ctrl+K only reach the window once the document has focus.
  const appRoot = useRef<HTMLDivElement>(null);
  useWindowLifecycle(settings, settingsModel.setSettings, appRoot, isDetached, selectionFollower(state));
  const connection = useConnection(connectionSinks(state), state.setStatus);
  const { connect } = connection;
  const connected = status.kind === "connected";
  const daemon = useDaemon(() => void connect(), connected, !isDetached && !status.serverName);
  usePersistence(
    isDetached,
    { envId: envs.envId, selected: store.selected, collapsedProjects: state.collapsedProjects, shapes: layout.shapes, detached: layout.detached, sessionSort: state.sessionSort },
    { sessions: store.sessions, environments: envs.environments, connected },
  );
  useAutoConnect(connection);
  // One caller per connection, so the picker is not handed a new function on every render.
  const cloudCall = useMemo(() => (client ? <T,>(method: string, params?: unknown) => client.call<T>(method, params) : null), [client]);
  useHiddenModelsSync(client, isDetached, settings.modelMarks);
  // Filled in by useAppModel once the session actions exist (a mod's `sessions.select` lands there).
  const selectRef = useRef<(sessionId: string) => void>(() => undefined);
  const modHost = useMemo(
    () => ({
      sessions: snapshotSessions(store.allSessions, envs.environments, environmentById),
      selected: store.selected,
      client,
      // A panel window asks the main window, which owns the selection.
      select: (sessionId: string) => {
        if (isDetached) return void emitPanelEvent({ kind: "select", sessionId });
        markModSwitch();
        selectRef.current(sessionId);
      },
    }),
    [store.allSessions, envs.environments, store.selected, client, isDetached],
  );
  // Trusted mods the daemon vouches for at load run in this window; the rest keep their frames.
  const mainMods = useMainContextMods(client && !status.serverName && client.daemon?.server !== true ? data.mods : null, (mod) => modEnabled(settings, mod), modBus, modHost);
  return { appRoot, selectRef, connect, selectServer: connection.selectServer, known: connection.known, daemon, cloudCall, modHost, mainMods };
}

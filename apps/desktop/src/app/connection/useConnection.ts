// The window's connection to the daemon: `connect` finds the daemon, wires its notifications to
// the window's state and restores what was running; `useAutoConnect` connects when the window mounts.

import { watchCloudBalance } from "./cloudBalance";
import { useCallback, useEffect, useRef, type Dispatch, type RefObject, type SetStateAction } from "react";

import type { EnvironmentInfo, SessionEventParams } from "@imperium/protocol";
import { DaemonClient, applyEvent, type DaemonConnection } from "@imperium/client";

import { findDaemon, insideTauri, rememberDevConnection } from "../../daemon/connection";
import { openServer, rememberServer, savedServer, SERVER_SELECTION } from "../../daemon/remoteConnection";
import { attachDaemon } from "../../daemon/userCall";
import { loadSettings } from "../../settings/settings";
import type { Status } from "../../shared/ConnectionBanner";
import { sessionOptions } from "../migrateProjects";
import { deliverStoredNotices, notificationHandlers } from "./notifications";
import { eventBuffer, listEnvironments, loadDaemonState, showEnvironments } from "./restore";
import type { ConnectionSinks } from "./sinks";

/** The connection as the window uses it. */
export type Connection = {
  /** Connects to `connection`, or to the daemon found (and, in the main window, started) when none is given. */
  connect: (connection?: DaemonConnection) => Promise<void>;
  selectServer: (name: string | null) => Promise<void>;
  /** Supersedes any attempt and closes the client (the window is going away). */
  disconnect: () => void;
  /** Sessions this window already follows, so a `session.created` notice for one it started itself does not subscribe twice. */
  known: RefObject<Set<string>>;
};

/** What a window remembers across its connections. */
type ConnectionMemory = { known: { current: Set<string> }; announcedDownloads: { current: Set<string> } };

/** Routes the client's notifications to their handlers and reports a lost connection. Returns the early-event buffer. */
function listen(client: DaemonClient, sinks: ConnectionSinks, memory: ConnectionMemory, live: () => boolean, lost: () => void) {
  const apply = ({ session_id, agent_id, event }: SessionEventParams) =>
    sinks.setSessions((all) =>
      all[session_id]
        ? { ...all, [session_id]: { ...applyEvent(all[session_id], { agent_id, event }, Date.now(), sessionOptions), updatedAt: Date.now() } }
        : all,
    );
  const events = eventBuffer(apply);
  const handlers = notificationHandlers({ ...sinks, ...memory, client, live, onSessionEvent: events.push });
  client.onNotification((notification) => handlers.get(notification.method)?.(notification.params));
  client.onClose(lost);
  if (!sinks.isDetached) watchCloudBalance(client, sinks.settingsRef, live);
  return events;
}

/** Peer-specific records must not be rendered against the next daemon. */
function clearPeerState(sinks: ConnectionSinks): void {
  sinks.setSelected(null);
  sinks.setSessions({});
  sinks.setAgentView(null);
  sinks.setDeleting(null);
  sinks.setApprovals([]);
  sinks.setBudgets(null);
  sinks.setFailureToasts([]);
  sinks.setEnvironments([]);
  sinks.setGitEnvironments([]);
  sinks.setEnvId(null);
  sinks.setModelTable(null);
  sinks.setLocalModels(null);
  sinks.setRuntimeInstall(null);
  sinks.setResidency({});
  sinks.setMods(null);
}

/**
 * Owns the daemon client of this window. Each connection attempt gets a generation; a superseded
 * attempt (React's development double-mount, a retry) closes its own client instead of adding a
 * second listener. `windowSinks` must hold only stable setters and refs: a connection keeps the ones it
 * was made with.
 */
export function useConnection(windowSinks: ConnectionSinks, setStatus: Dispatch<SetStateAction<Status>>): Connection {
  const { isDetached } = windowSinks;
  const generation = useRef(0);
  const known = useRef(new Set<string>());
  const migration = useRef<Promise<EnvironmentInfo[]> | null>(null);
  const current = useRef<DaemonClient | null>(null);
  const remote = useRef<ReturnType<typeof openServer> | null>(null);
  const retiring = useRef<Promise<void> | null>(null);
  const peer = useRef<string | null>(null);
  // Downloads already announced, so repeated progress reports for a finished one stay quiet.
  const announcedDownloads = useRef(new Set<string>());
  const latest = useRef(windowSinks);
  latest.current = windowSinks;

  const connectTo = useCallback(async (connection?: DaemonConnection, profile?: string | null) => {
    const attempt = ++generation.current;
    const live = () => attempt === generation.current;
    const priorRemote = remote.current;
    remote.current = null;
    attachDaemon(null);
    current.current?.close();
    current.current = null;
    migration.current = null;
    known.current.clear();
    announcedDownloads.current.clear();
    const name = insideTauri() ? (profile === undefined ? savedServer() : profile) : null;
    if (peer.current !== name) {
      peer.current = name;
      clearPeerState(latest.current);
    }
    if (priorRemote) retiring.current = priorRemote.close();
    setStatus({ kind: "connecting", serverName: name });
    const lost = () => {
      if (!live()) return;
      generation.current++;
      current.current = null;
      attachDaemon(null);
      setStatus({ kind: "failed", serverName: name, message: name ? "Lost the server connection." : "Lost the connection to Imperium Core." });
    };
    try {
      await retiring.current;
      if (!live()) return;
      const target = name ? null : connection ?? (await findDaemon(!isDetached && loadSettings().autoStartDaemon));
      if (!live()) return;
      const opening = name ? openServer(name) : null;
      remote.current = opening;
      const connecting = opening?.client ?? (target
        ? DaemonClient.connect(target, { client: { name: "imperium-desktop", version: "0.2.0" } })
        : null);
      if (!connecting) {
        setStatus({ kind: "failed", message: insideTauri() ? "Retry or select a server in Settings." : "Enter the daemon's URL and token to connect." });
        return;
      }
      const client = await connecting;
      if (!live()) {
        client.close();
        return;
      }
      current.current = client;
      attachDaemon(target, client);
      if (connection && !insideTauri()) rememberDevConnection(connection);
      const sinks = latest.current;
      const restored = await loadDaemonState(client, sinks, known, live, listen(client, sinks, { known, announcedDownloads }, live, lost));
      if (!live()) return;
      const envs = await listEnvironments(client, sinks, migration, !!name);
      if (!live()) return;
      showEnvironments(client, sinks, envs, restored, live);
      setStatus({ kind: "connected", client, serverName: name });
      void deliverStoredNotices(client, sinks);
    } catch (error) {
      if (!live()) return;
      generation.current++;
      current.current?.close();
      current.current = null;
      attachDaemon(null);
      setStatus({ kind: "failed", serverName: name, message: error instanceof Error ? error.message : String(error) });
    }
  }, [isDetached]);

  const connect = useCallback((connection?: DaemonConnection) => connectTo(connection), [connectTo]);
  const selectServer = useCallback((name: string | null) => {
    rememberServer(name);
    return connectTo(undefined, name);
  }, [connectTo]);

  const disconnect = useCallback(() => {
    generation.current++;
    current.current?.close();
    current.current = null;
    if (remote.current) retiring.current = remote.current.close();
    remote.current = null;
    attachDaemon(null);
  }, []);

  useEffect(() => {
    if (!insideTauri()) return;
    const follow = (event: StorageEvent) => {
      if (event.key === SERVER_SELECTION) void connectTo(undefined, event.newValue);
    };
    window.addEventListener("storage", follow);
    return () => window.removeEventListener("storage", follow);
  }, [connectTo]);

  return { connect, selectServer, disconnect, known };
}

/** Connects when the window mounts (and again if `connect` changes); leaving closes the client. */
export function useAutoConnect({ connect, disconnect }: Pick<Connection, "connect" | "disconnect">): void {
  useEffect(() => {
    void connect();
    return disconnect;
  }, [connect, disconnect]);
}

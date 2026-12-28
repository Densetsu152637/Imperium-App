// The words the session and the Resources panel use for the pool (docs/07-desktop-ui.md), apart
// from the components so they can be tested without a window. Everything named here comes from
// other computers: it is shown as plain text, with hidden characters made visible.

import type { AgentSummary, PoolAuditEntry, PoolRelayState, PoolWorker } from "@imperium/protocol";

const STATES: Record<PoolWorker["state"], string> = { connecting: "Connecting", connected: "Connected", lost: "Unreachable" };
const LOADS = { quiet: "quiet", busy: "busy", saturated: "saturated" } as const;

/** A worker's one line under its name: what it says of itself, or only whether it is there. */
export function workerLine(worker: PoolWorker): string {
  const report = worker.report;
  if (worker.state !== "connected" || !report) return STATES[worker.state];
  const gpu = report.gpus.map((each) => each.name).join(", ");
  const free = report.free_vram_mb === undefined ? "" : `${Math.round(report.free_vram_mb / 1024)} GB GPU memory free`;
  return [
    report.available ? "Takes work" : `Not taking work${report.reason ? `: ${report.reason}` : ""}`,
    `load ${LOADS[report.load]}`,
    relayMark(worker)?.toLowerCase(),
    gpu || "no GPU",
    free,
  ]
    .filter(Boolean)
    .join(" · ");
}

export const RELAY_LABEL = "Reach paired computers through the relay";

/** What the relay keeps, in the words of `REMOTE_DISCLOSURE` (settings/remote.ts). */
export const RELAY_DISCLOSURE =
  "Off your local network, the connection between your paired computers goes through the Imperium relay. The relay cannot read what you send, but it keeps metadata linked to your account: which computers connect, when, and how much. Software on this computer can evade the gates that keep agents from turning this on or hiding it.";

export const RELAY_CAPPED = "This month's relay limit is used up. Your local network still works.";

/** The switch's state, as announced when it changes. */
export const relayText = (state: Pick<PoolRelayState, "on">): string =>
  state.on ? "The relay is on." : "The relay is off. Paired computers are reached on your local network only.";

/** What a computer that takes work still lacks while the switch is on; `undefined` when nothing. */
export const relayNeedsRemote = (state: PoolRelayState): string | undefined =>
  state.on && !state.remote_access ? "For this computer to take work through the relay, turn on Away from home too." : undefined;

/** How a worker reached through the relay is marked; `undefined` for one that is not. */
export const relayMark = (worker: PoolWorker | undefined): string | undefined =>
  worker?.state === "connected" && worker.path === "relay" ? "Through the relay" : undefined;

/**
 * Whether `error` is the daemon saying it has no such call: a build without the relay, or one
 * from before it. Inside the app the code is only in the text.
 */
export const relayNotBuilt = (error: unknown): boolean =>
  (error as { code?: unknown } | null)?.code === -32601 ||
  /is not available in this build|unknown method|-32601/.test(error instanceof Error ? error.message : String(error));

/** The computer each subagent runs on, by task id; a subagent of this computer has none. */
export function machinesOf(agents: readonly AgentSummary[]): Record<string, string> {
  return Object.fromEntries(agents.flatMap((agent) => (agent.machine ? [[agent.agent_id, agent.machine]] : [])));
}

/** A size in bytes, short. */
export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** The audit entries as the file "Export" writes, one JSON value. */
export const auditFile = (entries: readonly PoolAuditEntry[]): string => `${JSON.stringify(entries, null, 2)}\n`;

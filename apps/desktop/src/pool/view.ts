// The words the session and the Resources panel use for the pool (docs/07-desktop-ui.md), apart
// from the components so they can be tested without a window. Everything named here comes from
// other computers: it is shown as plain text, with hidden characters made visible.

import type { AgentSummary, PoolAuditEntry, PoolWorker } from "@imperium/protocol";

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
    gpu || "no GPU",
    free,
  ]
    .filter(Boolean)
    .join(" · ");
}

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

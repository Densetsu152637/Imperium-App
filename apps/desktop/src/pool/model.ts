// The words and decisions of Settings → Machine pool (docs/07-desktop-ui.md), apart from the
// component so they can be tested without a window. Names and reports come from other computers:
// they are only ever shown as text.

import type { PoolPeer, PoolRight, PoolUnavailable, PoolWorker, PoolWorkerMode } from "@imperium/protocol";

/** Why this computer takes no work now, in words. */
export const UNAVAILABLE: Record<PoolUnavailable, string> = {
  off: "Worker mode is off.",
  paused: "You paused it.",
  busy: "This computer is busy with your own work.",
  on_battery: "It runs on battery. Tick “Also on battery” to offer it anyway.",
  power_unknown: "Whether it runs on battery is not known on this system. Tick “Also on battery” to offer it anyway.",
};

/** The header's and tray's words while worker mode is on; `null` while it is off. */
export const indicatorText = (mode: Pick<PoolWorkerMode, "enabled" | "paused"> | null): string | null =>
  !mode?.enabled ? null : mode.paused ? "Worker mode paused" : "Worker mode on";

/** The policy choices for when this computer offers itself (`pool.worker.when`). */
export const WHEN_CHOICES: { value: string; label: string }[] = [
  { value: "idle_or_away", label: "When I am idle or away" },
  { value: "away", label: "Only when I am away" },
  { value: "always", label: "Always" },
];

/** Settings keys the section draws with its own controls, so they are not repeated as rows. */
export const OWN_POOL_KEYS: ReadonlySet<string> = new Set([
  "pool.worker.enabled",
  "pool.worker.listen",
  "pool.worker.on_battery",
  "pool.worker.when",
]);

/**
 * How a computer this one sends work to is reached, in words; `lastSeen` formats a timestamp.
 * `undefined` for a computer this one does not send to: nothing is known of it.
 */
export function reachability(worker: PoolWorker | undefined, lastSeen: (at: string) => string): string | undefined {
  if (!worker) return undefined;
  const seen = worker.last_heard ? ` Last seen ${lastSeen(worker.last_heard)}.` : "";
  if (worker.state === "connected") {
    const report = worker.report;
    if (report && !report.available) return `Connected, not taking work${report.reason ? `: ${report.reason}` : ""}.${seen}`;
    return `Connected.${seen}`;
  }
  if (worker.state === "connecting") return `Connecting: not reached yet.${seen}`;
  return `Unreachable: it cannot be reached now and is still being tried.${seen}`;
}

/** The computers a pairing begun with `before` added or gave the right `gained`. */
export const newlyPaired = (before: readonly PoolPeer[], after: readonly PoolPeer[], gained: PoolRight): PoolPeer[] =>
  after.filter((peer) => peer[gained] && !before.some((old) => old.id === peer.id && old[gained]));

/** What a revoke takes away, for the question asked before it. */
export function revokeQuestion(name: string, right: PoolRight | undefined) {
  if (right === "serves") return { title: `Stop taking work from ${name}?`, body: "This computer will refuse its work. Sending work to it is not changed.", confirmLabel: "Stop taking work" };
  if (right === "uses") return { title: `Stop sending work to ${name}?`, body: "This computer will send it nothing. Taking work from it is not changed.", confirmLabel: "Stop sending work" };
  return { title: `Unpair ${name}?`, body: "Both directions end. Pairing again needs a new code.", confirmLabel: "Unpair" };
}

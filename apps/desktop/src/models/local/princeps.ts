// What the house-model card shows, as pure functions (test/princepsCard.test.ts). The daemon
// names a package only when it has a source, so no name means no download.

import type { LocalModelRow, ModelHouseStatus } from "@imperium/protocol";

const GIB = 1024 ** 3;

const gib = (bytes: number): string => (bytes / GIB).toFixed(1);

/** Whether the daemon offers a model. */
export const offered = (status: ModelHouseStatus | null): status is ModelHouseStatus & { name: string } =>
  typeof status?.name === "string" && status.name !== "";

/** Whether Download may be pressed: an offered package that fits, not there yet and not on its way. */
export const canInstall = (status: ModelHouseStatus | null): boolean =>
  offered(status) && status.unmet.length === 0 && !status.installed && !status.installing;

/** The download button's word: a failed download is continued. */
export const installLabel = (status: ModelHouseStatus): string => (status.error ? "Resume" : "Download");

/** The line under the name: the size, or how much of it has arrived. */
export function houseState(status: ModelHouseStatus): string {
  if (status.installing) {
    if (status.done_bytes === undefined) return `Downloading ${gib(status.size_bytes)} GiB…`;
    return `Downloading: ${gib(status.done_bytes)} of ${gib(status.size_bytes)} GiB.`;
  }
  if (status.installed) return `Downloaded (${gib(status.size_bytes)} GiB).`;
  return `${gib(status.size_bytes)} GiB download.`;
}

/** Whether a local model is the downloaded house package, by being in its folder. */
export const isHouseRow = (row: Pick<LocalModelRow, "path">): boolean => /[\\/]house[\\/]princeps([\\/]|$)/.test(row.path);

/** Why the downloaded model cannot be made the default yet, or null; a model's flags are checked on the press. */
export function houseRowBlocked(row: Pick<LocalModelRow, "enabled" | "problem" | "recovery"> | undefined): string | null {
  if (!row) return "It is not in the list of local models yet. Rescan the model folders.";
  if (row.problem) return row.problem;
  if (row.recovery) return row.recovery;
  return row.enabled ? null : "It is switched off. Turn local models and this model on first.";
}

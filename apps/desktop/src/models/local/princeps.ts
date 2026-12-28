// What the Princeps card shows, as pure functions (test/princepsCard.test.ts). The daemon names a
// package only when it has a source, so no name means no card and no download.

import type { ModelHouseStatus } from "@imperium/protocol";

/** Whether there is anything to show. */
export const offered = (status: ModelHouseStatus | null): status is ModelHouseStatus & { name: string } =>
  typeof status?.name === "string" && status.name !== "";

/** Whether Download may be pressed: an offered package that fits, not there yet and not on its way. */
export const canInstall = (status: ModelHouseStatus | null): boolean =>
  offered(status) && status.unmet.length === 0 && !status.installed && !status.installing;

/** The line under the name. */
export function houseState(status: ModelHouseStatus): string {
  if (status.installing) return "Downloading…";
  if (status.installed) return "Downloaded.";
  return `${(status.size_bytes / 1024 ** 3).toFixed(1)} GiB download.`;
}

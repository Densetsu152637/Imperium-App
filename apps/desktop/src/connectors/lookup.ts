// The built-in reference lookup (imperium_lookup) as Connectors and first run show it: what each
// pack's row says and which calls change it. No React here (test/lookupConnector.test.ts).

import type { LookupInstallParams, LookupPack, LookupPacksResult, McpServerInfo } from "@imperium/protocol";

/** The built-in server's row in `mcp.list`, and the setting that switches it. */
export const LOOKUP_ROW = "imperium_lookup";
export const LOOKUP_SETTING = "mcp.builtin.lookup.enabled";

export const isLookupRow = (server: Pick<McpServerInfo, "name" | "builtin">): boolean => server.builtin === true && server.name === LOOKUP_ROW;

/** `lookup.packs`, or a change to the packs, which is the user's own call. */
export type PackCall = (method: "lookup.packs" | "lookup.install" | "lookup.remove", params: unknown) => Promise<LookupPacksResult>;

/** A pack that is published has an address; only that one can be installed. */
export const published = (pack: LookupPack): boolean => pack.url !== "";

export function sizeText(bytes: number): string {
  if (bytes <= 0) return "size not published yet";
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function packStateText(pack: LookupPack): string {
  if (pack.installed) return "Installed";
  return published(pack) ? "Not installed" : "Not installed, not published yet";
}

/** The core packs an install of the core set would fetch. */
export const coreToInstall = (packs: LookupPack[]): LookupPack[] => packs.filter((pack) => pack.core && !pack.installed && published(pack));

/** The core set, with no further question: its packs, sizes and licences are on screen. */
export const installCore = (call: PackCall): Promise<LookupPacksResult> =>
  call("lookup.install", { packs: [], licences_accepted: [] } satisfies LookupInstallParams);

/**
 * One pack. A pack outside the core set is asked about first (`accept`), and nothing is called,
 * so nothing is downloaded, on a no: the answer is then null.
 */
export async function installPack(call: PackCall, pack: LookupPack, accept: (pack: LookupPack) => Promise<boolean>): Promise<LookupPacksResult | null> {
  if (!pack.core && !(await accept(pack))) return null;
  return call("lookup.install", { packs: [pack.id], licences_accepted: pack.core ? [] : [pack.id] } satisfies LookupInstallParams);
}

export const removePack = (call: PackCall, pack: LookupPack): Promise<LookupPacksResult> => call("lookup.remove", { packs: [pack.id] });

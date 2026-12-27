// Sharing sessions between people: a redacted bundle (`session.bundle`), importing one
// (`session.import`) and forking an imported session (`session.branch` with an environment).
// The daemon answers all three only to the user's own calls.

import type { RedactionSpan, SessionBundleParams } from "@imperium/protocol";

/** Which dialog a session's menu asked for. */
export type SharingKind = "share" | "import" | "fork";

export const NO_GUARANTEE = "No finding does not mean there are no secrets. Read the session before you share it.";

/** The choices the dialog makes: everything else is left out of a bundle. */
export const bundleParams = (sessionId: string, keep: string[], dryRun: boolean): SessionBundleParams => ({
  session_id: sessionId,
  dry_run: dryRun,
  include_memory: false,
  include_personal: false,
  include_binary: [],
  keep,
});

/** Only a finding that merely looks like a secret can be left in the bundle. */
export const canKeep = (span: Pick<RedactionSpan, "strength">): boolean => span.strength === "heuristic";

/** `keep` with `id` added or removed. */
export const toggleKeep = (keep: string[], id: string): string[] => (keep.includes(id) ? keep.filter((kept) => kept !== id) : [...keep, id]);

/** The spans, one per finding: the same text anywhere in the session has the same id. */
export const findings = (spans: RedactionSpan[]): RedactionSpan[] => [...new Map(spans.map((span) => [span.id, span])).values()];

// The built-in entry in Connectors: its switch and its packs. It has no edit, remove or test, as
// it is part of Imperium. It makes no calls.

import type { LookupPack, McpBuiltinState } from "@imperium/protocol";
import { Badge, Notice, Switch } from "@imperium/ui";
import { LookupPackList } from "./LookupPackList.tsx";
import { coreToInstall } from "./lookup.ts";

const BADGES: Record<McpBuiltinState, { text: string; tone: "ok" | "warn" | "neutral" }> = {
  on: { text: "On", tone: "ok" },
  off: { text: "Off", tone: "neutral" },
  no_packs: { text: "On, no pack installed", tone: "warn" },
  unavailable: { text: "Unavailable on this computer", tone: "warn" },
};

export function LookupEntry({
  state,
  packs,
  error = null,
  busy = false,
  serverMode = false,
  onToggle,
  onInstallCore,
  onInstall,
  onRemove,
}: {
  state: McpBuiltinState;
  /** null while the packs are being read. */
  packs: LookupPack[] | null;
  error?: string | null;
  busy?: boolean;
  serverMode?: boolean;
  onToggle: (enabled: boolean) => void;
  onInstallCore: () => void;
  onInstall: (pack: LookupPack) => void;
  onRemove: (pack: LookupPack) => void;
}) {
  const badge = BADGES[state];
  const none = packs !== null && !packs.some((pack) => pack.installed);
  return (
    <section className="connectors-section" aria-labelledby="lookup-heading">
      <div className="connectors-section-head">
        <h3 id="lookup-heading">Reference lookup (built in)</h3>
        <Badge tone={badge.tone}>{badge.text}</Badge>
        <Switch checked={state !== "off"} disabled={serverMode || busy} onChange={onToggle} label="Reference lookup enabled" />
      </div>
      <p className="connectors-note">Offline dictionaries and API references that agents can look things up in.</p>
      {serverMode && <p className="connectors-note">The packs on a server are managed on the server, with imperium lookup.</p>}
      {error && <Notice tone="danger">{error}</Notice>}
      {none && (
        <p className="connectors-note">
          Reference packs are not installed.{" "}
          {!serverMode && (
            <button className="small" disabled={busy || coreToInstall(packs).length === 0} onClick={onInstallCore}>
              Install
            </button>
          )}
        </p>
      )}
      {busy && <p role="status">Working on the packs…</p>}
      {packs && <LookupPackList packs={packs} busy={busy} onInstall={serverMode ? undefined : onInstall} onRemove={serverMode ? undefined : onRemove} />}
    </section>
  );
}

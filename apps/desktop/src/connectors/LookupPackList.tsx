// The reference packs as a list: version, state, size, licence and attribution of each, with its
// actions where the view offers any. It makes no calls.

import type { LookupPack } from "@imperium/protocol";
import { packStateText, published, sizeText } from "./lookup.ts";

export function LookupPackList({
  packs,
  busy = false,
  onInstall,
  onRemove,
}: {
  packs: LookupPack[];
  busy?: boolean;
  onInstall?: (pack: LookupPack) => void;
  onRemove?: (pack: LookupPack) => void;
}) {
  return (
    <ul className="lookup-packs">
      {packs.map((pack) => (
        <li key={pack.id}>
          <div>
            <strong>{pack.id}</strong> {pack.version} · {pack.core ? "core" : "optional"} · {sizeText(pack.bytes)} · {pack.licence} · {packStateText(pack)}
          </div>
          <p className="muted">{pack.attribution}</p>
          {pack.installed
            ? onRemove && (
                <button className="small" disabled={busy} onClick={() => onRemove(pack)} aria-label={`Remove ${pack.id}`}>
                  Remove
                </button>
              )
            : onInstall && (
                <button className="small" disabled={busy || !published(pack)} onClick={() => onInstall(pack)} aria-label={`Install ${pack.id}`}>
                  Install
                </button>
              )}
        </li>
      ))}
    </ul>
  );
}

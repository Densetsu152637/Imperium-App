// Settings → Machine pool → Audit: this computer's pool audit entries (`pool.audit`), newest
// first, a page at a time, and Export to a file the user picks. Read only.

import { useCallback, useState } from "react";
import { escapeHidden } from "@imperium/client";
import type { PoolAuditEntry, PoolAuditResult } from "@imperium/protocol";

import { callAsUser, type Caller } from "../daemon/userCall";
import { saveTextFile } from "../sessions/exportSession";
import { auditFile } from "./view";

const PAGE = 50;
const EXPORT_PAGE = 500;

export function PoolAudit({ client }: { client: Caller }) {
  const [entries, setEntries] = useState<PoolAuditEntry[] | null>(null);
  const [more, setMore] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const page = useCallback(
    async (before: number | undefined, limit: number) => {
      const result = await callAsUser<PoolAuditResult>(client, "pool.audit", { before, limit });
      return result?.entries ?? [];
    },
    [client],
  );
  const run = (action: () => Promise<unknown>) => {
    setError(null);
    action().catch((failure: unknown) => setError(failure instanceof Error ? failure.message : String(failure)));
  };
  const show = (before?: number) =>
    run(async () => {
      const next = await page(before, PAGE);
      setEntries((all) => (before === undefined ? next : [...(all ?? []), ...next]));
      setMore(next.length === PAGE);
    });
  const exportAll = () =>
    run(async () => {
      const all: PoolAuditEntry[] = [];
      for (;;) {
        const next = await page(all.at(-1)?.id, EXPORT_PAGE);
        all.push(...next);
        if (next.length < EXPORT_PAGE) break;
      }
      await saveTextFile("imperium-pool-audit.json", auditFile(all));
    });

  return (
    <section aria-label="Pool audit" style={{ overflowWrap: "anywhere" }}>
      <h4>Audit</h4>
      <button type="button" onClick={() => show()}>
        {entries === null ? "Show entries" : "Refresh"}
      </button>{" "}
      <button type="button" onClick={exportAll}>
        Export
      </button>
      {error && <p role="alert">{error}</p>}
      {entries?.length === 0 && <p className="muted">No entries.</p>}
      {entries && entries.length > 0 && (
        <ul className="list" aria-label="Audit entries">
          {entries.map((entry) => (
            <li key={entry.id}>
              <span className="muted">{new Date(entry.at).toLocaleString()}</span> {escapeHidden(entry.action.replaceAll("_", " "))}
              {entry.peer && ` · ${escapeHidden(entry.peer)}`}
              {entry.detail && ` · ${escapeHidden(entry.detail)}`}
            </li>
          ))}
        </ul>
      )}
      {more && (
        <button type="button" onClick={() => show(entries?.at(-1)?.id)}>
          Load more
        </button>
      )}
    </section>
  );
}

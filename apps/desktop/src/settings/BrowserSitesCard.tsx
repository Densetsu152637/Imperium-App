// The saved browser site grants, with a way to forget each.

import { useCallback, useEffect, useState } from "react";
import type { BrowserSiteGrant, BrowserSitesListResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice } from "@imperium/ui";
import { Row } from "../components/SettingsRow";
import { wideningCaller } from "../daemon/userCall";

function describe(grant: BrowserSiteGrant): string {
  if (grant.decision === "deny") return "Never allowed";
  const reach = grant.read_only ? "Reading allowed; clicking and typing ask" : "Allowed";
  return grant.migrated ? `${reach} (from your allowed web domains)` : reach;
}

/** `browser.sites_list` and `browser.sites_revoke`. Hidden when Imperium Core does not offer them. */
export function BrowserSitesCard({ client }: { client: DaemonClient }) {
  const [grants, setGrants] = useState<BrowserSiteGrant[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(
    () =>
      wideningCaller(client)
        .call<BrowserSitesListResult>("browser.sites_list", {})
        .then((result) => setGrants(result.grants)),
    [client],
  );

  useEffect(() => {
    load().catch(() => setGrants(null));
  }, [load]);

  const revoke = async (pattern: string) => {
    setError(null);
    try {
      await wideningCaller(client).call("browser.sites_revoke", { pattern });
      await load();
    } catch (failure) {
      setError(String(failure instanceof Error ? failure.message : failure));
    }
  };

  if (grants === null) return null;
  return (
    <section aria-label="Browser sites">
      <h3>Browser sites</h3>
      {error && <Notice tone="danger">{error}</Notice>}
      {grants.length === 0 && <p>No saved sites. The agent asks before it uses one.</p>}
      {grants.map((grant) => (
        <Row key={grant.pattern} label={grant.pattern} description={describe(grant)}>
          <button type="button" aria-label={`Remove ${grant.pattern}`} onClick={() => void revoke(grant.pattern)}>
            Remove
          </button>
        </Row>
      ))}
    </section>
  );
}

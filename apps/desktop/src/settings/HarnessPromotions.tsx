// Promoted versions (one-click revert), standing ranges (revoke) and the changes canaried under
// them, for the user to review afterwards.

import { useEffect, useState } from "react";

import type { HarnessPromotionsResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { callGated } from "../daemon/userCall";

export function HarnessPromotions({ client }: { client: DaemonClient }) {
  const [found, setFound] = useState<HarnessPromotionsResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [round, setRound] = useState(0);
  useEffect(() => {
    let live = true;
    callGated<HarnessPromotionsResult>(client, "harnesses.promotions", {}).then(
      (result) => live && setFound(result),
      (reason: unknown) => live && setError(String(reason)),
    );
    return () => {
      live = false;
    };
  }, [client, round]);
  const act = (method: "harnesses.revert" | "harnesses.range_revoke", params: object) =>
    void callGated(client, method, params).then(
      () => setRound((n) => n + 1),
      (reason: unknown) => setError(String(reason)),
    );
  if (error) return <p role="alert">{error}</p>;
  if (!found) return null;
  return (
    <ul>
      {(found.promotions ?? []).map((p) => (
        <li key={`${p.package}-${p.version}`}>
          {p.package} version {p.version}, proposed by {p.author_model}
          <button className="ghost" onClick={() => act("harnesses.revert", { package: p.package })}>
            Revert {p.package}
          </button>
        </li>
      ))}
      {(found.ranges ?? []).map((r) => (
        <li key={`${r.package}-${r.knob}`}>
          {r.package}: {r.knob} may be {r.values?.join(", ")}
          <button className="ghost" onClick={() => act("harnesses.range_revoke", { package: r.package, knob: r.knob })}>
            Revoke
          </button>
        </li>
      ))}
      {(found.canaried ?? []).map((c, index) => (
        <li key={index}>
          Canaried: {c.package} {c.knob} = {c.value}
          {c.reverted ? " (reverted)" : ""}
        </li>
      ))}
    </ul>
  );
}

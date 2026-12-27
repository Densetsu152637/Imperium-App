// Settings → Agents: the exact calculator's environment. Nothing is downloaded without a yes: the
// card names the size, source and folder beside its Set up button.

import { useCallback, useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import { Badge, Notice, useConfirm } from "@imperium/ui";

import { callAsUser } from "../daemon/userCall";
import { CAS_BADGES, casActions, type CasView } from "./cas";

/** How often a running setup is asked about. */
const POLL_MS = 2000;

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** `setting` changes with `tools.cas.enabled`, so the card follows it. */
export function CasCard({ client, setting }: { client: DaemonClient; setting: string }) {
  const [view, setView] = useState<CasView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [question, confirm] = useConfirm();

  const load = useCallback(
    () =>
      client
        .call<CasView>("cas.state", {})
        .then((next) => {
          setView(next);
          setError(null);
        })
        // An older daemon has no such method: the card then stays away.
        .catch(() => setView(null)),
    [client],
  );
  useEffect(() => void load(), [load, setting]);

  const running = view?.state === "setting_up";
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => void load(), POLL_MS);
    return () => clearInterval(timer);
  }, [running, load]);

  const change = async (method: "cas.setup" | "cas.remove") => {
    setBusy(true);
    try {
      setView(await callAsUser<CasView>(client, method, {}));
      setError(null);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    const yes = await confirm({
      title: "Remove the exact calculator?",
      body: "Its Python is deleted from this computer, and your earlier answer about it is forgotten.",
      confirmLabel: "Remove",
    });
    if (yes) await change("cas.remove");
  };

  if (!view) return null;
  const badge = CAS_BADGES[view.state];
  const actions = casActions(view);
  // A server sets up and removes it for no connection.
  const onServer = client.daemon?.server === true;
  return (
    <section className="card runtime-card" aria-labelledby="cas-title">
      {question}
      <div className="section-head">
        <h3 id="cas-title">Exact calculator</h3>
        <Badge tone={badge.tone}>{badge.text}</Badge>
      </div>
      <p>
        Agents' computer algebra tool. It needs its own Python: {view.size}, from {view.source}, into {view.folder}. New sessions get it when it is ready.
      </p>
      {view.reason && (
        <p className="muted" role="status">
          {view.reason}
        </p>
      )}
      {error && (
        <Notice tone="danger" title="The exact calculator">
          {error}
        </Notice>
      )}
      {!onServer && actions.setUp && (
        <button className="small" disabled={busy} onClick={() => void change("cas.setup")}>
          {actions.setUp}
        </button>
      )}
      {!onServer && actions.remove && (
        <button className="ghost small" disabled={busy} onClick={() => void remove()}>
          Remove
        </button>
      )}
    </section>
  );
}

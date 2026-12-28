// Settings → Imperium Cloud: the account, its balance and spend, the cloud and local caps, the
// data policy, top-up, the low-balance alert and the security notices.

import { useCallback, useEffect, useState } from "react";

import type { CloudLimits, CloudOpenTopUpResult, CloudSetLimitsResult, CloudStatusResult, CloudUsageResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice, useConfirm } from "@imperium/ui";

import { LoadingState } from "../components/LoadingState";
import { CloudSignInRow } from "./CloudSignInRow";
import { Row } from "../components/SettingsRow";
import { wideningCaller } from "../daemon/userCall";
import { accountValues, loadAlert, parseAmount, raisesCap, saveAlert, type AccountValue } from "../models/cloudAccount";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

const SPEND = [["spent_today", "Today"], ["spent_week", "This week"], ["spent_month", "This month"]] as const;
const CLOUD_CAPS = [["cloud_per_request", "Per request"], ["cloud_daily", "Per day"], ["cloud_monthly", "Per month"]] as const;
const LOCAL_CAPS = [["per_session_micro", "Per session"], ["daily_micro", "Per day"], ["monthly_micro", "Per month"]] as const;

type CapKey = (typeof LOCAL_CAPS)[number][0];

const amountText = (micro: number | null): string => (micro === null ? "" : String(micro / 1_000_000));

/** The read-only part, from the daemon's strings alone. */
export function CloudAccountRows({ values }: { values: Map<string, AccountValue> }) {
  const text = (name: string) => values.get(name)?.text;
  return (
    <>
      {text("unavailable") && <Notice tone="info">Balance unavailable: {text("unavailable")}. The local caps below still apply.</Notice>}
      {text("gap") && <Notice tone="info">{text("gap")}</Notice>}
      {text("balance") && <Row label="Balance">{text("balance")}</Row>}
      {SPEND.map(([name, label]) => text(name) && <Row key={name} label={`Spent: ${label.toLowerCase()}`}>{text(name)}</Row>)}
      {CLOUD_CAPS.map(([name, label]) => text(name) && <Row key={name} label={`Cloud cap: ${label.toLowerCase()}`} description="Changed in the web portal.">{text(name)}</Row>)}
      {text("data_policy") && <Row label="Data policy" description="Chosen in the web portal.">{text("data_policy")?.replaceAll("_", " ")}</Row>}
    </>
  );
}

export function CloudSection({ client, saveOn, onDevices }: { client: DaemonClient; saveOn?: DaemonClient; onDevices?: () => void }) {
  const [status, setStatus] = useState<CloudStatusResult | null>(null);
  const [view, setView] = useState<CloudUsageResult | null>(null);
  const [drafts, setDrafts] = useState<Record<CapKey, string> | null>(null);
  const [below, setBelow] = useState(() => amountText(loadAlert().belowMicro));
  const [error, setError] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);
  const [question, confirm] = useConfirm();

  const load = useCallback(async () => {
    try {
      const next = await client.call<CloudStatusResult>("cloud.status", {});
      setStatus(next);
      setDrafts({ per_session_micro: amountText(next.limits.per_session_micro), daily_micro: amountText(next.limits.daily_micro), monthly_micro: amountText(next.limits.monthly_micro) });
      setView(next.signed_in ? await client.call<CloudUsageResult>("cloud.usage", { group_by: "account" }) : null);
    } catch (failed) {
      setError(message(failed));
    }
  }, [client]);
  useEffect(() => void load(), [load]);

  if (!status) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState />;
  const values = view ? accountValues(view) : new Map<string, AccountValue>();
  const symbol = view?.currency === "AUD" ? "A$" : view?.currency === "USD" ? "US$" : "account currency";

  const saveCaps = async () => {
    if (!drafts) return;
    setError(null);
    setInfo(null);
    const next: CloudLimits = { ...status.limits };
    for (const [key, label] of LOCAL_CAPS) {
      const micro = parseAmount(drafts[key]);
      if (micro === undefined) return setError(`${label}: enter an amount of zero or more, or leave it empty.`);
      next[key] = micro;
    }
    if (raisesCap(status.limits, next) && !(await confirm({ title: "Raise the spending cap?", body: "Imperium will be allowed to spend more of your Imperium Cloud balance.", confirmLabel: "Raise" }))) return;
    try {
      await wideningCaller(saveOn ?? client).call<CloudSetLimitsResult>("cloud.set_limits", next);
      await load();
    } catch (failed) {
      setError(message(failed));
    }
  };

  const openPortal = async (page: "top_up" | "account") => {
    setError(null);
    try {
      const result = await wideningCaller(saveOn ?? client).call<CloudOpenTopUpResult>("cloud.open_top_up", { page });
      setInfo(result.opened ? null : `Open this page in your browser: ${result.url}`);
    } catch (failed) {
      setError(message(failed));
    }
  };

  const saveBelow = (text: string) => {
    setBelow(text);
    const micro = parseAmount(text);
    if (micro !== undefined) saveAlert({ belowMicro: micro, notified: false });
  };

  return (
    <>
      {question}
      {error && <Notice tone="danger">{error}</Notice>}
      {info && <Notice tone="info">{info}</Notice>}
      {!status.signed_in && status.revocation_pending && <Notice tone="info">Signed out here. The key is revoked when the gateway can be reached.</Notice>}
      {status.signed_in ? (
        <>
          <Row label="Account" description={status.key_hint ?? undefined}>
            {status.account?.email ?? "Signed in"}
          </Row>
          {status.account && <Row label="Signed in with">{status.account.provider}</Row>}
        </>
      ) : (
        <CloudSignInRow caller={wideningCaller(saveOn ?? client)} signedIn={false} available={status.available} onChange={load} />
      )}
      <CloudAccountRows values={values} />
      {status.signed_in && (
        <Row label="Add credit" description="Payment happens only on the web portal.">
          <button type="button" onClick={() => void openPortal("top_up")}>Top up</button>
        </Row>
      )}
      {drafts && (
        <section className="settings-section" aria-label="Local caps">
          <h3 className="settings-subhead">Local caps ({symbol})</h3>
          {LOCAL_CAPS.map(([key, label]) => (
            <Row key={key} label={label} description="Empty is no local cap.">
              <input inputMode="decimal" aria-label={`Local cap ${label.toLowerCase()}`} value={drafts[key]} onChange={(event) => setDrafts({ ...drafts, [key]: event.target.value })} />
            </Row>
          ))}
          <button type="button" onClick={() => void saveCaps()}>Save caps</button>
        </section>
      )}
      <Row label={`Alert when the balance is under (${symbol})`} description="One notification each time it falls below. Empty turns it off.">
        <input inputMode="decimal" aria-label="Low balance amount" value={below} onChange={(event) => saveBelow(event.target.value)} />
      </Row>
      {status.notices.map((notice) => (
        <Notice key={notice.id} tone="info">{notice.message}</Notice>
      ))}
      {status.signed_in && (
        <>
          {onDevices && (
            <Row label="Devices" description="Your computers and phones.">
              <button type="button" onClick={onDevices}>Open Devices</button>
            </Row>
          )}
          <Row label="Manage account" description="In the web portal: passkeys, sign out everywhere, delete the account.">
            <button type="button" onClick={() => void openPortal("account")}>Manage account</button>
          </Row>
          <CloudSignInRow caller={wideningCaller(saveOn ?? client)} signedIn onChange={load} />
        </>
      )}
    </>
  );
}

// The Imperium Cloud account view (`cloud.usage` with `group_by: "account"`) and the low-balance
// alert. Every amount arrives as text the daemon formatted with `A$` or `US$`; nothing here
// formats money.

import type { CloudLimits, CloudUsageResult } from "@imperium/protocol";

export type AccountValue = { micro: number; text: string };

/** The view's rows by name; see `crates/imperium-core/src/cloud/account.rs`. */
export function accountValues(view: CloudUsageResult): Map<string, AccountValue> {
  const values = new Map<string, AccountValue>();
  for (const row of view.rows) {
    const at = row.group.indexOf("\t");
    if (at > 0) values.set(row.group.slice(0, at), { micro: row.charged_micro, text: row.group.slice(at + 1) });
  }
  return values;
}

export type LowBalanceAlert = { belowMicro: number | null; notified: boolean };

/** Off until the user sets an amount: the gateway reports no top-up amount to take a default from. */
export const ALERT_OFF: LowBalanceAlert = { belowMicro: null, notified: false };

const ALERT_KEY = "imperium.cloud.lowBalance";

export function loadAlert(storage: Pick<Storage, "getItem"> = localStorage): LowBalanceAlert {
  try {
    const saved = JSON.parse(storage.getItem(ALERT_KEY) ?? "null") as Partial<LowBalanceAlert> | null;
    return typeof saved?.belowMicro === "number" ? { belowMicro: saved.belowMicro, notified: saved.notified === true } : ALERT_OFF;
  } catch {
    return ALERT_OFF;
  }
}

export function saveAlert(alert: LowBalanceAlert, storage: Pick<Storage, "setItem"> = localStorage): void {
  storage.setItem(ALERT_KEY, JSON.stringify(alert));
}

/** Notifies once when the balance is under the amount, and again only after it has risen back. */
export function checkBalance(alert: LowBalanceAlert, balanceMicro: number): { notify: boolean; alert: LowBalanceAlert } {
  if (alert.belowMicro === null) return { notify: false, alert };
  const low = balanceMicro < alert.belowMicro;
  return { notify: low && !alert.notified, alert: { ...alert, notified: low } };
}

/** An amount typed by the user in micro-units; null when empty, undefined when not an amount. */
export function parseAmount(text: string): number | null | undefined {
  const trimmed = text.trim();
  if (!trimmed) return null;
  const amount = Number(trimmed);
  return Number.isFinite(amount) && amount >= 0 ? Math.round(amount * 1_000_000) : undefined;
}

/** Whether `next` raises any cap (the daemon's rule): a larger amount, or a cap removed. */
export function raisesCap(current: CloudLimits, next: CloudLimits): boolean {
  const looser = (now: number | null, then: number | null) => now !== null && (then === null || then > now);
  return (
    looser(current.per_session_micro, next.per_session_micro) ||
    looser(current.daily_micro, next.daily_micro) ||
    looser(current.monthly_micro, next.monthly_micro) ||
    (!current.allow_local_api && next.allow_local_api)
  );
}

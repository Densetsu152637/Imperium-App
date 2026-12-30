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

/** The three lines on what an account gives, and what needs none. */
export const ACCOUNT_GIVES = [
  "An account is optional. You can use your own model providers while signed out.",
  "When available, Imperium Cloud lets you use hosted models and track inference spending.",
  "The inference balance and spending caps are separate from hosting.",
];
export const LOCAL_NEEDS_NO_ACCOUNT = "Everything local works without an account.";
export const NOT_OPEN_TITLE = "Imperium Cloud is not open yet";
export const NOT_OPEN_REASON = "It has no public address yet, so nothing is sent.";

/** Only a daemon that says `false` turns the buttons off; an older one says nothing. */
export const isOpen = (status: { available?: boolean }): boolean => status.available !== false;

/** Low is under the user's alert amount, or with the alert off, nothing left. */
export function isLowBalance(balanceMicro: number, alert: LowBalanceAlert): boolean {
  return alert.belowMicro === null ? balanceMicro <= 0 : balanceMicro < alert.belowMicro;
}

export type AccountAction = "create" | "sign_in" | "account" | "devices" | "sign_out";

export type AccountButtonModel = {
  /** The button's accessible name: everything it shows, in words. */
  label: string;
  /** The visible words beside the icon; empty when signed out. */
  text: string;
  entries: { action: AccountAction; label: string; disabled?: boolean }[];
};

/** The title bar's account button for a status and the account view's balance. */
export function accountButton(
  status: { signed_in: boolean; available?: boolean; account: { email: string } | null },
  balance: AccountValue | undefined,
  alert: LowBalanceAlert = ALERT_OFF,
): AccountButtonModel {
  if (!status.signed_in) {
    const off = !isOpen(status);
    return {
      label: "Account",
      text: "",
      entries: [
        { action: "create", label: "Create account", disabled: off },
        { action: "sign_in", label: "Sign in", disabled: off },
      ],
    };
  }
  const email = status.account?.email ?? "";
  const low = balance !== undefined && isLowBalance(balance.micro, alert);
  const initial = email.charAt(0).toUpperCase();
  return {
    label: ["Account", email, balance && `inference balance ${balance.text}`, low && "low balance"].filter(Boolean).join(", "),
    text: [initial, balance?.text, low && "Low balance"].filter(Boolean).join(" · "),
    entries: [
      { action: "account", label: "Account" },
      { action: "devices", label: "Devices" },
      { action: "sign_out", label: "Sign out" },
    ],
  };
}

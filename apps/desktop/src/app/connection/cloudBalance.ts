// The low-balance alert: while the app is connected and an amount is set, the balance is read
// every five minutes and a system notice says once when it is under the amount.

import type { CloudStatusResult, CloudUsageResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { accountValues, checkBalance, loadAlert, saveAlert } from "../../models/cloudAccount";
import { notify } from "../../shared/notify";
import type { AppSettings } from "../../settings/settings";

const EVERY_MS = 300_000;

async function checkOnce(client: Pick<DaemonClient, "call">, settings: AppSettings): Promise<void> {
  // Off (the default): the gateway is not asked at all.
  if (loadAlert().belowMicro === null) return;
  const status = await client.call<CloudStatusResult>("cloud.status", {});
  if (!status.signed_in) return;
  const view = await client.call<CloudUsageResult>("cloud.usage", { group_by: "account" });
  const balance = accountValues(view).get("balance");
  if (!balance) return;
  const checked = checkBalance(loadAlert(), balance.micro);
  saveAlert(checked.alert);
  if (checked.notify) {
    await notify({ kind: "budget", title: "Imperium Cloud balance is low", body: `${balance.text} left.` }, settings);
  }
}

/** Checks now and every five minutes until `live` turns false. */
export function watchCloudBalance(client: Pick<DaemonClient, "call">, settings: { current: AppSettings }, live: () => boolean): void {
  const run = () => {
    if (!live()) return;
    void checkOnce(client, settings.current)
      .catch(() => undefined)
      .finally(() => setTimeout(run, EVERY_MS));
  };
  run();
}

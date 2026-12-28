// The title bar's account button: Create account and Sign in when signed out; the initial, the
// balance and the account's pages when signed in. A narrow window puts the same entries into the
// Help menu (`items`), and a window on a server has neither.

import { CircleUser, LogOut, Plus, Smartphone, UserPlus, type LucideIcon } from "lucide-react";
import { useState } from "react";

import type { CloudOpenTopUpResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { useConfirm } from "@imperium/ui";

import { Menu, type MenuItem } from "../components/Menu";
import { wideningCaller } from "../daemon/userCall";
import { accountButton, loadAlert, type AccountAction } from "../models/cloudAccount";
import { signOut } from "../models/cloudSignIn";
import { SIGN_OUT_QUESTION } from "../settings/CloudSignInRow";
import { openExternal } from "../shared/openExternal";
import { CloudSignInDialog, type SignInIntent } from "./CloudSignInDialog";
import { cloudAccountChanged, useCloudAccount } from "./useCloudAccount";
import "./accountButton.css";

const ICONS: Record<AccountAction, LucideIcon> = { create: UserPlus, sign_in: CircleUser, account: CircleUser, devices: Smartphone, top_up: Plus, sign_out: LogOut };

export function useAccountButton(client: DaemonClient | null, openSettings: (section: string) => void, narrow: boolean) {
  const { status, balance } = useCloudAccount(client);
  const [intent, setIntent] = useState<SignInIntent | null>(null);
  const [question, confirm] = useConfirm();
  const model = status ? accountButton(status, balance, loadAlert()) : null;

  const run = async (action: AccountAction) => {
    if (action === "create") return setIntent("create");
    if (action === "sign_in") return setIntent("sign_in");
    if (action === "account") return openSettings("cloud");
    if (action === "devices") return openSettings("remote");
    if (!client) return;
    const caller = wideningCaller(client);
    try {
      if (action === "top_up") {
        const result = await caller.call<CloudOpenTopUpResult>("cloud.open_top_up", { page: "top_up" });
        if (!result.opened) await openExternal(result.url);
      } else if (await confirm(SIGN_OUT_QUESTION)) {
        await signOut(caller);
        cloudAccountChanged();
      }
    } catch {
      // The section says what went wrong and offers the same action.
      openSettings("cloud");
    }
  };

  const items: MenuItem[] = (model?.entries ?? []).map((entry, index) => ({
    label: entry.label,
    icon: ICONS[entry.action],
    disabled: entry.disabled,
    reason: entry.disabled ? "Not open yet" : undefined,
    separatorBefore: narrow && index === 0,
    onSelect: () => void run(entry.action),
  }));

  return {
    /** For the Help menu of a narrow window. */
    items: narrow ? items : [],
    button: model && !narrow ? <Menu label={model.label} icon={CircleUser} className="account-button" text={model.text || undefined} items={items} /> : null,
    dialog: (
      <>
        {question}
        {intent && client && <CloudSignInDialog caller={wideningCaller(client)} intent={intent} onClose={() => setIntent(null)} />}
      </>
    ),
  };
}

// Signed out: what an account gives, with Create account and Sign in (both open the one dialog).
// Signed in: Sign out.

import { useState, type MouseEvent } from "react";

import { Notice, useConfirm } from "@imperium/ui";

import { CloudSignInDialog, type SignInIntent } from "../account/CloudSignInDialog";
import { cloudAccountChanged } from "../account/useCloudAccount";
import { Row } from "../components/SettingsRow";
import type { Caller } from "../daemon/userCall";
import { ACCOUNT_GIVES, isOpen, LOCAL_NEEDS_NO_ACCOUNT, NOT_OPEN_REASON, NOT_OPEN_TITLE } from "../models/cloudAccount";
import { signOut } from "../models/cloudSignIn";
import "./cloudAccount.css";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export const SIGN_OUT_QUESTION = {
  title: "Sign out of Imperium Cloud?",
  body: "This device's key is revoked and `imperium:` models stop working until you sign in again.",
  confirmLabel: "Sign out",
};

export function CloudSignInRow({ caller, signedIn, available, onChange }: { caller: Caller; signedIn: boolean; available?: boolean; onChange: () => unknown }) {
  const [intent, setIntent] = useState<SignInIntent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [question, confirm] = useConfirm();
  const open = isOpen({ available });

  // WebKit does not focus a clicked button, and the dialog gives focus back to what had it.
  const openDialog = (next: SignInIntent) => (event: MouseEvent<HTMLButtonElement>) => {
    event.currentTarget.focus();
    setIntent(next);
  };

  const leave = async () => {
    setError(null);
    if (!(await confirm(SIGN_OUT_QUESTION))) return;
    try {
      const result = await signOut(caller);
      if (result.revocation_pending) setError("Signed out here. The key is revoked when the gateway can be reached.");
      cloudAccountChanged();
      onChange();
    } catch (failed) {
      setError(message(failed));
    }
  };

  return (
    <>
      {question}
      {error && <Notice tone="danger">{error}</Notice>}
      {signedIn ? (
        <Row label="Sign out">
          <button type="button" onClick={() => void leave()}>Sign out</button>
        </Row>
      ) : (
        <section className="settings-section cloud-offer" aria-label="Imperium account">
          {!open && <Notice tone="info" title={NOT_OPEN_TITLE}>{NOT_OPEN_REASON}</Notice>}
          <ul>{ACCOUNT_GIVES.map((line) => <li key={line}>{line}</li>)}</ul>
          <p>{LOCAL_NEEDS_NO_ACCOUNT}</p>
          <div className="cloud-actions">
            <button type="button" className="primary" disabled={!open} onClick={openDialog("create")}>Create account</button>
            <button type="button" disabled={!open} onClick={openDialog("sign_in")}>Sign in</button>
          </div>
        </section>
      )}
      {intent && (
        <CloudSignInDialog
          caller={caller}
          intent={intent}
          onClose={() => {
            setIntent(null);
            onChange();
          }}
        />
      )}
    </>
  );
}

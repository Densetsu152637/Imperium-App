// Sign in to and out of Imperium Cloud. Nothing is stored until the user confirms the account the
// browser signed in with.

import { useEffect, useState } from "react";

import type { CloudSignInPollResult, CloudSignInStarted } from "@imperium/protocol";
import { Notice, useConfirm } from "@imperium/ui";

import { Row } from "../components/SettingsRow";
import type { Caller } from "../daemon/userCall";
import { DISCLOSURE, pollSignIn, signOut, startSignIn } from "../models/cloudSignIn";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));
const POLL_MS = 2000;

export function CloudSignInRow({ caller, signedIn, onChange }: { caller: Caller; signedIn: boolean; onChange: () => unknown }) {
  const [reading, setReading] = useState(false);
  const [started, setStarted] = useState<CloudSignInStarted | null>(null);
  const [poll, setPoll] = useState<CloudSignInPollResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [question, confirm] = useConfirm();
  const waiting = started !== null && (poll === null || poll.state === "pending");

  const end = () => {
    setStarted(null);
    setPoll(null);
  };
  const ask = async (id: string, answer?: boolean) => {
    try {
      const next = await pollSignIn(caller, id, answer);
      if (next.state === "signed_in" || next.state === "declined" || next.state === "failed") {
        end();
        if (next.state === "failed") setError(next.message ?? "Sign-in failed.");
        onChange();
      } else setPoll(next);
    } catch (failed) {
      end();
      setError(message(failed));
    }
  };

  useEffect(() => {
    if (!waiting || !started) return;
    const timer = setTimeout(() => void ask(started.sign_in_id), POLL_MS);
    return () => clearTimeout(timer);
  });

  const start = async () => {
    setReading(false);
    setError(null);
    try {
      setStarted(await startSignIn(caller));
    } catch (failed) {
      setError(message(failed));
    }
  };

  const leave = async () => {
    setError(null);
    if (!(await confirm({ title: "Sign out of Imperium Cloud?", body: "This device's key is revoked and `imperium:` models stop working until you sign in again.", confirmLabel: "Sign out" }))) return;
    try {
      const result = await signOut(caller);
      if (result.revocation_pending) setError("Signed out here. The key is revoked when the gateway can be reached.");
      onChange();
    } catch (failed) {
      setError(message(failed));
    }
  };

  const account = poll?.state === "awaiting_confirmation" ? poll.account : null;

  return (
    <>
      {question}
      {error && <Notice tone="danger">{error}</Notice>}
      {reading && (
        <section className="settings-section" aria-label="Before you sign in">
          <ul>{DISCLOSURE.map((line) => <li key={line}>{line}</li>)}</ul>
          <button type="button" onClick={() => void start()}>Accept and continue</button>
          <button type="button" onClick={() => setReading(false)}>Cancel</button>
        </section>
      )}
      {waiting && started && (
        <Row label="Finish signing in in your browser" description={started.authorization_url ?? undefined}>
          <button type="button" onClick={() => void ask(started.sign_in_id, false)}>Cancel</button>
        </Row>
      )}
      {account && started && (
        <Row label={`Signed in as ${account.email} with ${account.provider}. Store the key?`}>
          <button type="button" onClick={() => void ask(started.sign_in_id, true)}>Store key</button>
          <button type="button" onClick={() => void ask(started.sign_in_id, false)}>Decline</button>
        </Row>
      )}
      {!reading && !started && (
        <Row label={signedIn ? "Sign out" : "Sign in"}>
          <button type="button" onClick={() => (signedIn ? void leave() : setReading(true))}>{signedIn ? "Sign out" : "Sign in"}</button>
        </Row>
      )}
    </>
  );
}

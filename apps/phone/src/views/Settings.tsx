import { TRANSCRIPT_VIEWS } from "@imperium/client";
import { Badge, Notice, useConfirm } from "@imperium/ui";
import { useEffect, useState } from "react";

import { describe } from "../bridge/errors.ts";
import { getLock, notifySettings, setLock, setNotifySettings, signedIn, signIn, signOut, type ComputerView, type NotifySettings } from "../bridge/native.ts";
import { PairingForm, type PairingEntry } from "../pairing.tsx";
import { useTranscriptView, viewStore } from "../state/transcriptView.ts";
import { LINK_STATUS } from "./status.ts";

export function Settings({
  computers,
  onPair,
  onUnpair,
}: {
  computers: ComputerView[];
  onPair: (entry: PairingEntry, device: string) => Promise<void>;
  onUnpair: (computer: string) => Promise<void>;
}) {
  const [dialog, confirm] = useConfirm();
  const [failure, setFailure] = useState<string | null>(null);
  const unpair = async (computer: ComputerView) => {
    const agreed = await confirm({
      title: `Unpair ${computer.name}?`,
      body: "This phone forgets the computer and deletes its key. To remove the phone from the computer's list too, run imperium phone revoke there.",
      confirmLabel: "Unpair",
      tone: "danger",
    });
    if (!agreed) return;
    setFailure(null);
    await onUnpair(computer.id).catch((reason: unknown) => setFailure(describe(reason)));
  };
  return (
    <>
      {dialog}
      {failure !== null && (
        <Notice tone="danger" title="The computer was not unpaired">
          {failure}
        </Notice>
      )}
      <SessionOutput />
      <AwayFromHome />
      {computers.length > 0 && <AppLock />}
      {computers.length > 0 && <Notifications />}
      {computers.length > 0 && (
        <section className="stack">
          <h2>Paired computers</h2>
          <ul className="list">
            {computers.map((computer) => (
              <li key={computer.id} className="card row">
                <span className="row-title">{computer.name}</span>
                <Badge tone={LINK_STATUS[computer.status].tone}>{LINK_STATUS[computer.status].label}</Badge>
                <span className="row-detail">{computer.address}</span>
                <button type="button" className="danger small" aria-label={`Unpair ${computer.name}`} onClick={() => void unpair(computer)}>
                  Unpair
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
      <section className="stack">
        <h2>Pair a computer</h2>
        <PairingForm onPair={onPair} />
      </section>
    </>
  );
}

/** How much of the work a session shows; kept on this phone. */
function SessionOutput() {
  const chosen = useTranscriptView();
  return (
    <fieldset className="stack">
      <legend>Session output</legend>
      {TRANSCRIPT_VIEWS.map(({ value, label, description }) => (
        <label key={value} className="row">
          <input type="radio" name="session-output" checked={chosen === value} onChange={() => viewStore.set(value)} />
          <span>
            {label} <span className="row-detail">{description}</span>
          </span>
        </label>
      ))}
    </fieldset>
  );
}

/** Signing in for the relay. Off until the user does; the key stays on the native side. */
function AwayFromHome() {
  const [signed, setSigned] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    signedIn().then(setSigned, (reason: unknown) => setFailure(describe(reason)));
  }, []);
  const change = (next: boolean) => {
    setFailure(null);
    setBusy(true);
    (next ? signIn() : signOut())
      .then(
        () => setSigned(next),
        (reason: unknown) => setFailure(describe(reason)),
      )
      .finally(() => setBusy(false));
  };
  return (
    <section className="stack">
      <h2>Away from home</h2>
      <p className="row-detail">
        Sign in to reach your computers through the Imperium relay when they are not on this network. The relay cannot read what you send, but sees your
        account and when you connect. Pair again after signing in.
      </p>
      {failure !== null && (
        <Notice tone="danger" title="Sign-in">
          {failure}
        </Notice>
      )}
      {signed !== null && (
        <button type="button" className={signed ? "danger small" : "small"} disabled={busy} onClick={() => change(!signed)}>
          {signed ? "Sign out" : "Sign in"}
        </button>
      )}
    </section>
  );
}

/** The app lock switch, kept by the native side. */
function AppLock() {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    getLock().then(setEnabled, (reason: unknown) => setFailure(describe(reason)));
  }, []);
  const change = (next: boolean) => {
    setFailure(null);
    setLock(next).then(
      () => setEnabled(next),
      (reason: unknown) => setFailure(describe(reason)),
    );
  };
  return (
    <section className="stack">
      <h2>App lock</h2>
      {failure !== null && (
        <Notice tone="danger" title="The app lock could not be changed">
          {failure}
        </Notice>
      )}
      {enabled !== null && (
        <label className="row">
          <input type="checkbox" checked={enabled} onChange={(event) => change(event.target.checked)} />
          <span>Ask to unlock before answering or controlling</span>
        </label>
      )}
    </section>
  );
}

/** The two notification switches, kept by the native side. */
function Notifications() {
  const [settings, setSettings] = useState<NotifySettings | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    notifySettings().then(setSettings, (reason: unknown) => setFailure(describe(reason)));
  }, []);
  const change = (next: NotifySettings) => {
    setFailure(null);
    setNotifySettings(next).then(
      () => setSettings(next),
      (reason: unknown) => setFailure(describe(reason)),
    );
  };
  return (
    <section className="stack">
      <h2>Notifications</h2>
      {failure !== null && (
        <Notice tone="danger" title="The notification settings could not be changed">
          {failure}
        </Notice>
      )}
      {settings !== null && (
        <>
          <label className="row">
            <input type="checkbox" checked={settings.notifications} onChange={(event) => change({ ...settings, notifications: event.target.checked })} />
            <span>Notifications</span>
          </label>
          {settings.background_supported && (
            <label className="row">
              <input
                type="checkbox"
                checked={settings.background}
                disabled={!settings.notifications}
                onChange={(event) => change({ ...settings, background: event.target.checked })}
              />
              <span>Check for approvals while the app is closed</span>
            </label>
          )}
        </>
      )}
    </section>
  );
}

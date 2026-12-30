// Settings → Devices: this computer, the one switch for using your devices away from home, and the
// paired phones. No address, port or listener is named here: those are under Self-hosting.

import { useCallback, useEffect, useId, useRef, useState } from "react";
import type { PhoneDevicesResult, PoolPeersResult, RemoteStatusResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice, useConfirm } from "@imperium/ui";
import { CloudSignInDialog } from "../account/CloudSignInDialog";
import { cloudAccountChanged } from "../account/useCloudAccount";
import { LoadingState } from "../components/LoadingState";
import { Row } from "../components/SettingsRow";
import { Switch } from "../components/Switch";
import { callAsUser, wideningCaller } from "../daemon/userCall";
import { NOT_OPEN_REASON, NOT_OPEN_TITLE } from "../models/cloudAccount";
import { PhonePairing } from "./PhonePairing";
import { AWAY, awayState } from "./phoneLink";
import { REMOTE_DISCLOSURE } from "./remote";
import "./devices.css";

type Props = {
  client: DaemonClient;
  /** Shows Self-hosting, where a phone on the same network is set up. */
  onSelfHosting: () => void;
  /** Whether `phone.bind` is set, so a phone can pair without Imperium Cloud. */
  ownNetwork: boolean;
};

export function RemoteSection({ client, onSelfHosting, ownNetwork }: Props) {
  const [dialog, confirm] = useConfirm();
  const [status, setStatus] = useState<RemoteStatusResult | null>(null);
  const [devices, setDevices] = useState<PhoneDevicesResult["devices"]>([]);
  const [name, setName] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  const list = useRef<HTMLDivElement>(null);
  /** Where focus goes once a revoked phone's row is gone: the next one's button, or `""`. */
  const refocus = useRef<string | null>(null);
  const reason = useId();
  const fail = (failure: unknown) => setError(String(failure instanceof Error ? failure.message : failure));

  const load = useCallback(() => {
    wideningCaller(client).call<RemoteStatusResult>("remote.status", {}).then(setStatus, fail);
    wideningCaller(client).call<PhoneDevicesResult>("phone.devices", {}).then((result) => setDevices(result.devices), fail);
    // The computer's name is the machine pool's; without the pool it stays "This computer".
    callAsUser<PoolPeersResult>(client, "pool.peers", {}).then((result) => setName(result.self_name ?? null), () => setName(null));
  }, [client]);
  useEffect(load, [load]);

  useEffect(() => {
    const next = refocus.current;
    if (next === null) return;
    const buttons = [...(list.current?.querySelectorAll<HTMLButtonElement>("button[data-revoke]") ?? [])];
    const target = buttons.find((button) => button.dataset.revoke === next) ?? (next === "" ? list.current?.querySelector<HTMLButtonElement>("button") : null);
    if (!target) return;
    refocus.current = null;
    target.focus();
  }, [devices]);

  const change = async (method: "remote.enable" | "remote.disable") => {
    if (method === "remote.enable" && !(await confirm({ title: "Use your devices away from home?", body: REMOTE_DISCLOSURE, confirmLabel: "I accept, turn on" }))) return;
    setError(null);
    await wideningCaller(client).call<RemoteStatusResult>(method, {}).then(setStatus, fail);
    load();
  };
  const revoke = async (id: string, device: string) => {
    if (!(await confirm({ title: `Revoke ${device}?`, body: "It can no longer reach this computer until you pair it again.", confirmLabel: "Revoke", tone: "danger" }))) return;
    setError(null);
    const at = devices.findIndex((each) => each.id === id);
    refocus.current = devices[at + 1]?.id ?? devices[at - 1]?.id ?? "";
    await wideningCaller(client).call("phone.revoke", { id }).then(load, (failure: unknown) => {
      refocus.current = null;
      fail(failure);
    });
  };

  if (!status) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState />;
  const { open, signedIn, away, why, switchOff, pairingBlocked } = awayState(status, ownNetwork);
  const selfHosting = (
    <button type="button" className="ghost" onClick={onSelfHosting}>
      Open Self-hosting
    </button>
  );
  return (
    <>
      {dialog}
      {error && <Notice tone="danger">{error}</Notice>}
      {!open && (
        <Notice tone="info" title={NOT_OPEN_TITLE}>
          {NOT_OPEN_REASON}
        </Notice>
      )}
      <Row
        label={name ?? "This computer"}
        description={
          <>
            {status.fingerprint === undefined ? "Its fingerprint is made when you first turn on use away from home." : `Fingerprint ${status.fingerprint}.`}{" "}
            {away ? "Reachable from your devices away from home." : "Not reachable away from home."}
          </>
        }
      />
      <Row label={AWAY} description={<span id={reason}>{why ?? REMOTE_DISCLOSURE}</span>}>
        <Switch
          checked={status.on}
          onChange={(on) => void change(on ? "remote.enable" : "remote.disable")}
          label={AWAY}
          disabled={switchOff}
        />
      </Row>
      {!signedIn && (
        <Row label="Sign in" description="A phone on the same network can also be set up under Self-hosting.">
          <button type="button" className="primary" disabled={!open} aria-describedby={open ? undefined : reason} onClick={(event) => {
            // WebKit does not focus a clicked button, and the dialog gives focus back to what had it.
            event.currentTarget.focus();
            setSigningIn(true);
          }}>
            Sign in
          </button>
          {selfHosting}
        </Row>
      )}
      {signingIn && (
        <CloudSignInDialog
          caller={wideningCaller(client)}
          intent="sign_in"
          onClose={() => {
            setSigningIn(false);
            cloudAccountChanged();
            load();
          }}
        />
      )}
      <div ref={list} role="group" aria-label="Paired phones">
        <h3 className="settings-subhead">Paired phones</h3>
        <PhonePairing
          client={client}
          blocked={pairingBlocked === null ? undefined : { why: pairingBlocked, onSelfHosting }}
        />
        {devices.map((device) => (
          <Row key={device.id} label={device.name} description={`Paired ${device.paired_at}. May ${device.scopes.join(", ")}.`}>
            <button type="button" className="danger small" data-revoke={device.id} aria-label={`Revoke ${device.name}`} onClick={() => void revoke(device.id, device.name)}>
              Revoke
            </button>
          </Row>
        ))}
      </div>
    </>
  );
}

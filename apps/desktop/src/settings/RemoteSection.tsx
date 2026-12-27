// The Away from home section: the relay switch and the paired phones.

import { useCallback, useEffect, useState } from "react";
import type { PhoneDevicesResult, RemoteStatusResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice, useConfirm } from "@imperium/ui";
import { LoadingState } from "../components/LoadingState";
import { Row } from "../components/SettingsRow";
import { wideningCaller } from "../daemon/userCall";
import { REMOTE_DISCLOSURE } from "./remote";

export function RemoteSection({ client }: { client: DaemonClient }) {
  const [dialog, confirm] = useConfirm();
  const [status, setStatus] = useState<RemoteStatusResult | null>(null);
  const [devices, setDevices] = useState<PhoneDevicesResult["devices"]>([]);
  const [error, setError] = useState<string | null>(null);
  const fail = (failure: unknown) => setError(String(failure instanceof Error ? failure.message : failure));

  const load = useCallback(() => {
    wideningCaller(client).call<RemoteStatusResult>("remote.status", {}).then(setStatus, fail);
    wideningCaller(client).call<PhoneDevicesResult>("phone.devices", {}).then((result) => setDevices(result.devices), fail);
  }, [client]);
  useEffect(load, [load]);

  const change = async (method: "remote.enable" | "remote.disable") => {
    if (method === "remote.enable" && !(await confirm({ title: "Turn on Away from home?", body: REMOTE_DISCLOSURE, confirmLabel: "I accept, turn on" }))) return;
    setError(null);
    await wideningCaller(client).call<RemoteStatusResult>(method, {}).then(setStatus, fail);
    load();
  };
  const revoke = async (id: string, name: string) => {
    if (!(await confirm({ title: `Revoke ${name}?`, body: "It can no longer reach this computer until you pair it again.", confirmLabel: "Revoke", tone: "danger" }))) return;
    setError(null);
    await wideningCaller(client).call("phone.revoke", { id }).then(load, fail);
  };

  if (!status) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState />;
  return (
    <>
      {dialog}
      {error && <Notice tone="danger">{error}</Notice>}
      <Row label="Away from home" description={REMOTE_DISCLOSURE}>
        <button type="button" onClick={() => void change(status.on ? "remote.disable" : "remote.enable")}>
          {status.on ? "Turn off" : "Turn on"}
        </button>
      </Row>
      {status.account_email === undefined && (
        <Notice tone="warn">Not signed in to Imperium Cloud. Sign in under Connectors (or run imperium cloud login), then turn this on.</Notice>
      )}
      {status.fingerprint !== undefined && <Row label="This computer" description={`Fingerprint ${status.fingerprint}`} />}
      <Row label="Pair a phone" description="Run imperium phone pair on this computer and scan the QR code it shows with the phone app." />
      {devices.map((device) => (
        <Row key={device.id} label={device.name} description={`Paired ${device.paired_at}. May ${device.scopes.join(", ")}.`}>
          <button type="button" className="danger small" aria-label={`Revoke ${device.name}`} onClick={() => void revoke(device.id, device.name)}>
            Revoke
          </button>
        </Row>
      ))}
    </>
  );
}

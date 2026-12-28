// The "Pair a phone" row of Devices: the QR code and link the phone app pairs from, on
// this computer's own daemon; anywhere else, the command that makes them.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import { Notice } from "@imperium/ui";
import { Row, RowNote } from "../components/SettingsRow";
import { appBridge, attachedToken } from "../daemon/userCall";
import { CLOSED, createPairing, onThisComputer, qrPath, requestPairLink, validFor, type PairLink } from "./phoneLink";

function QrImage({ modules }: { modules: PairLink["modules"] }) {
  const { side, path } = qrPath(modules);
  return (
    <svg className="pairing-qr" role="img" aria-label="QR code of the pairing link, which is also below as text" viewBox={`0 0 ${side} ${side}`} width="240" height="240" shapeRendering="crispEdges">
      <rect width={side} height={side} fill="white" />
      <path d={path} fill="black" />
    </svg>
  );
}

/** Why no phone can pair just now, and the way to the other way of pairing. */
export type Blocked = { why: string; onSelfHosting: () => void };

export function PhonePairing({ client, blocked }: { client: DaemonClient; blocked?: Blocked }) {
  const [local, setLocal] = useState(false);
  const [view, setView] = useState(CLOSED);
  const [pairing] = useState(() => createPairing((scopes) => requestPairLink(scopes, appBridge()), setView));

  useEffect(() => {
    let live = true;
    setLocal(false);
    void onThisComputer(appBridge(), attachedToken(), client.daemon?.server === true).then((here) => live && setLocal(here));
    return () => {
      live = false;
      pairing.close();
    };
  }, [client, pairing]);

  // A code already shown is of no use once nothing can reach this computer.
  const off = blocked !== undefined;
  useEffect(() => {
    if (off) pairing.close();
  }, [off, pairing]);

  if (!local) {
    return <Row label="Pair a phone" description="Run imperium phone pair on this computer and scan the QR code it shows with the phone app." />;
  }
  if (blocked) {
    return (
      <Row label="Pair a phone" description={`${blocked.why} A phone on the same network can be set up under Self-hosting.`}>
        <button type="button" disabled>
          Pair a phone
        </button>
        <button type="button" className="ghost" onClick={blocked.onSelfHosting}>
          Set up under Self-hosting
        </button>
      </Row>
    );
  }
  return (
    <>
      <Row label="Pair a phone" description="Show a QR code for the phone app. The phone may read and approve.">
        <button type="button" aria-expanded={view.open} onClick={() => (view.open ? pairing.close() : void pairing.open())}>
          {view.open ? "Close" : "Pair a phone"}
        </button>
      </Row>
      {view.open && (
        <RowNote sub>
          <label>
            <input type="checkbox" checked={view.resume} onChange={(event) => void pairing.setResume(event.target.checked)} /> Let this phone resume agents and start their suggestions
          </label>
          {view.error && <Notice tone="danger">{view.error}</Notice>}
          {view.code && (
            <>
              <p>
                <QrImage modules={view.code.modules} />
              </p>
              <p>
                <input type="text" className="pairing-link" readOnly aria-label="Pairing link" value={view.code.link} onFocus={(event) => event.target.select()} />
              </p>
            </>
          )}
          {/* One region that stays, so the code's lifetime and its end are both read out. */}
          <p role="status">
            {view.busy && "Making a pairing code…"}
            {view.code && `Scan the code with the phone app, or paste the link into it. It works once and stays valid for ${validFor(view.code.expires_in_s)}.`}
            {view.expired && "The code expired."}
          </p>
          {view.expired && (
            <button type="button" onClick={() => void pairing.renew()}>
              New code
            </button>
          )}
        </RowNote>
      )}
    </>
  );
}

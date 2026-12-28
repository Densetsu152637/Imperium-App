// The "Pair a phone" row of Away from home: the QR code and link the phone app pairs from, on
// this computer's own daemon; anywhere else, the command that makes them.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import { Notice } from "@imperium/ui";
import { Row, RowNote } from "../components/SettingsRow";
import { appBridge, attachedToken } from "../daemon/userCall";
import { CLOSED, createPairing, onThisComputer, qrPath, requestPairLink, validFor, type PairLink } from "./phonePairing";

function QrImage({ modules }: { modules: PairLink["modules"] }) {
  const { side, path } = qrPath(modules);
  return (
    <svg role="img" aria-label="QR code of the pairing link, which is also below as text" viewBox={`0 0 ${side} ${side}`} width="240" height="240" shapeRendering="crispEdges">
      <rect width={side} height={side} fill="white" />
      <path d={path} fill="black" />
    </svg>
  );
}

export function PhonePairing({ client }: { client: DaemonClient }) {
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

  if (!local) {
    return <Row label="Pair a phone" description="Run imperium phone pair on this computer and scan the QR code it shows with the phone app." />;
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
          {view.busy && <p role="status">Making a pairing code…</p>}
          {view.error && <Notice tone="danger">{view.error}</Notice>}
          {view.code && (
            <>
              <p>
                <QrImage modules={view.code.modules} />
              </p>
              <p>
                <input type="text" readOnly aria-label="Pairing link" value={view.code.link} onFocus={(event) => event.target.select()} />
              </p>
              <p>Scan the code with the phone app, or paste the link into it. It works once and stays valid for {validFor(view.code.expires_in_s)}.</p>
            </>
          )}
          {view.expired && (
            <p role="status">
              The code expired.{" "}
              <button type="button" onClick={() => void pairing.renew()}>
                New code
              </button>
            </p>
          )}
        </RowNote>
      )}
    </>
  );
}

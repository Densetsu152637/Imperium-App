// The relay switch of Settings → Machine pool (docs/journeys/settings/SET-16-machine-pool.md).
// It shows the daemon's answer, never the click. A daemon without the call gets no row (the
// section does not render this one).

import { useId } from "react";
import { Notice } from "@imperium/ui";
import type { PoolRelayState } from "@imperium/protocol";
import { Row } from "../components/SettingsRow";
import { RELAY_CAPPED, RELAY_DISCLOSURE, RELAY_LABEL, relayNeedsRemote, relayText } from "./view";

/** What `pool.relay.status` gave; `null` for a daemon that has no such call. */
export type RelayRead = { state: PoolRelayState } | { failed: string } | null;

type Props = { read: NonNullable<RelayRead>; busy: boolean; onSet: (on: boolean) => void };

export function RelayRow({ read, busy, onSet }: Props) {
  const disclosure = useId();
  if ("failed" in read) return <Notice tone="danger">Could not read the relay switch: {read.failed}</Notice>;
  const { state } = read;
  const needs = relayNeedsRemote(state);
  return (
    <>
      <Row label={RELAY_LABEL} description={<span id={disclosure}>{RELAY_DISCLOSURE}</span>}>
        {/* Not `disabled` while busy: that would take the keyboard's focus off it. */}
        <input
          type="checkbox"
          role="switch"
          aria-label={RELAY_LABEL}
          aria-describedby={disclosure}
          aria-disabled={busy}
          checked={state.on}
          onChange={(event) => {
            if (!busy) onSet(event.target.checked);
          }}
        />
      </Row>
      <div role="status" aria-label="Relay">
        <p className="muted">
          {relayText(state)}
          {needs && ` ${needs}`}
        </p>
        {state.capped && <Notice tone="info">{RELAY_CAPPED}</Notice>}
      </div>
    </>
  );
}

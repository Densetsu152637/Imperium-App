// The machine pool in two places. Devices lists the paired computers, their state and how to remove
// them; Self-hosting pairs a computer over the local network and turns worker mode on. Every call is the user's own (`callAsUser`). A daemon
// that refuses them (no pool feature, or not this computer's) gets the reason and no controls.

import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Badge, EmptyState, Notice, useConfirm } from "@imperium/ui";
import type {
  PoolPairAcceptResult,
  PoolPairBeginResult,
  PoolPeer,
  PoolPeersResult,
  PoolRelayState,
  PoolRevokeResult,
  PoolRight,
  PoolStatusResult,
  PoolWorkerMode,
} from "@imperium/protocol";
import { callAsUser, type Caller } from "../daemon/userCall";
import { Row } from "../components/SettingsRow";
import { LoadingState } from "../components/LoadingState";
import { UNAVAILABLE, WHEN_CHOICES, newlyPaired, reachability, revokeQuestion } from "./model";
import { relayMark, relayNotBuilt } from "./view";
import { PoolAudit } from "./PoolAudit";
import { RelayRow, type RelayRead } from "./RelayRow";
import { publishWorkerMode } from "./workerMode";

type Data = { peers: PoolPeersResult; status: PoolStatusResult; mode: PoolWorkerMode; relay: RelayRead };

type Props = {
  client: Caller;
  /** Which half to show: no address is on the Devices one. */
  view: "devices" | "pairing";
  /** Devices' way to the pairing, which is under Self-hosting. */
  onPair?: () => void;
  /** `pool.worker.when` as configured, and how to change it; absent while settings load. */
  when?: { value: unknown; set: (value: string) => void };
  /** The other pool settings (limits), as ordinary settings rows. */
  rows?: ReactNode;
};

const REFRESH_MS = 5000;
const PAIRING_MS = 1500;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));
const when_seen = (at: string) => new Date(at).toLocaleString();

export function PoolSection({ client, view, onPair, when, rows }: Props) {
  const [data, setData] = useState<Data | null>(null);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [code, setCode] = useState("");
  const [shown, setShown] = useState<PoolPairBeginResult | null>(null);
  const [paired, setPaired] = useState<PoolPeer | null>(null);
  const [onBattery, setOnBattery] = useState<boolean | null>(null);
  const before = useRef<PoolPeer[]>([]);
  const [question, confirm] = useConfirm();

  const call = useCallback(<Result,>(method: string, params: unknown = {}) => callAsUser<Result>(client, method, params), [client]);

  const load = useCallback(async () => {
    const [peers, status, mode, relay] = await Promise.all([
      call<PoolPeersResult>("pool.peers"),
      call<PoolStatusResult>("pool.status"),
      call<PoolWorkerMode>("pool.worker.status"),
      // Its failure is the row's own: a build without the relay has none, and the rest works.
      call<PoolRelayState>("pool.relay.status").then(
        (state): RelayRead => ({ state }),
        (failure: unknown): RelayRead => (relayNotBuilt(failure) ? null : { failed: message(failure) }),
      ),
    ]);
    setData({ peers, status, mode, relay });
    publishWorkerMode(mode);
    return peers;
  }, [call]);

  const loaded = data !== null;
  useEffect(() => {
    let live = true;
    const read = () =>
      void load().then(
        () => { if (live) setUnavailable(null); },
        (failure: unknown) => { if (live) setUnavailable(message(failure)); },
      );
    read();
    const timer = window.setInterval(read, shown ? PAIRING_MS : REFRESH_MS);
    return () => { live = false; window.clearInterval(timer); };
  }, [load, shown]);

  // The code was used or expired once the daemon says no pairing waits any more.
  useEffect(() => {
    if (!shown || !data || data.peers.pairing_open) return;
    const [peer] = newlyPaired(before.current, data.peers.peers, "serves");
    setShown(null);
    if (peer) setPaired(peer);
    else setNotice("The code expired or was not used. Nothing was paired.");
  }, [shown, data]);

  const run = async (operation: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await operation();
      await load();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  const begin = () =>
    run(async () => {
      setPaired(null);
      before.current = data?.peers.peers ?? [];
      const result = await call<PoolPairBeginResult>("pool.pair_begin");
      // Read first, so the last read (no pairing open) is not taken for the end of this one.
      await load();
      setShown(result);
    });

  const accept = (event: FormEvent) => {
    event.preventDefault();
    void run(async () => {
      setPaired(null);
      const { peer } = await call<PoolPairAcceptResult>("pool.pair_accept", { code: code.trim() });
      setCode("");
      setPaired(peer);
    });
  };

  const revoke = async (peer: PoolPeer, right?: PoolRight) => {
    if (!(await confirm(revokeQuestion(peer.name, right)))) return;
    await run(async () => {
      const result = await call<PoolRevokeResult>("pool.revoke", right ? { id: peer.id, right } : { id: peer.id });
      if (!result.found) setNotice(`${peer.name} was not paired that way any more.`);
      else if (!result.peer_told) setNotice(`Done here. ${peer.name} was not reached, so its list still shows the pairing, which this computer refuses.`);
    });
  };

  const worker = (enabled: boolean, battery: boolean) =>
    run(async () => {
      publishWorkerMode(await call<PoolWorkerMode>("pool.worker.enable", { enabled, on_battery: battery }));
    });

  const relayTo = (on: boolean) =>
    run(async () => {
      await call<PoolRelayState>("pool.relay.set", { on });
    });

  if (!data) {
    if (!unavailable) return <LoadingState />;
    return <Notice tone="info">The machine pool is not available here: {unavailable}</Notice>;
  }

  const { peers, status, mode, relay } = data;
  const battery = onBattery ?? mode.on_battery;
  const own = `${peers.self_name ?? "This computer"}: ${peers.self_id ?? "fingerprint not reported by imperium-core"}`;

  return (
    <>
      {question}
      {unavailable && loaded && <Notice tone="danger">Could not read the machine pool again: {unavailable}</Notice>}
      {error && <Notice tone="danger">{error}</Notice>}
      {notice && <Notice tone="info">{notice}</Notice>}

      {view === "pairing" && (
        <>
          <h3 className="settings-subhead">Pair a computer</h3>
          <p className="muted">
            For computers of your own that should share work, without Imperium Cloud. Computers on your local network only. A pairing gives one direction: to let both send work to each other, pair a second time with the
            roles swapped.
          </p>
          <Row label="Take work from another computer" description="Shows a one-time code to enter on the computer that will send work. This computer listens on the local network until the code is used or expires.">
            <button type="button" disabled={busy || shown !== null || peers.pairing_open} onClick={() => void begin()}>Show pairing code</button>
          </Row>
          {shown && (
            <div role="group" aria-label="Pairing code">
              <p><code>{shown.code}</code></p>
              <p className="muted">
                Expires in {Math.ceil(shown.expires_in_s / 60)} min. Waiting at {shown.addresses.join(", ")}.
              </p>
              <p className="muted">This computer — {own}</p>
            </div>
          )}
          <Row label="Send work to another computer" description="Enter the code the other computer shows.">
            <form onSubmit={accept}>
              <input aria-label="Pairing code from the other computer" value={code} onChange={(event) => setCode(event.target.value)} autoComplete="off" spellCheck={false} />
              <button type="submit" disabled={busy || code.trim() === ""}>Pair</button>
            </form>
          </Row>
          {paired && (
            <div role="status" aria-label="Paired">
              <Notice tone="info">
                Paired with {paired.name}. Check that the other computer shows the same two fingerprints. This computer — {own}. Other computer —{" "}
                {paired.name}: {paired.id}
              </Notice>
            </div>
          )}

        </>
      )}

      {view === "devices" && (
        <>
          <h3 className="settings-subhead">Your other computers</h3>
          {peers.peers.length === 0 ? (
            <EmptyState title="No paired computers." />
          ) : (
            <ul aria-label="Paired computers">
              {peers.peers.map((peer) => {
                const worker = peer.uses ? status.workers.find((each) => each.id === peer.id) : undefined;
                const reach = peer.uses ? reachability(worker, when_seen) : undefined;
                const mark = relayMark(worker);
                return (
                  <li key={peer.id} aria-label={peer.name}>
                    <strong>{peer.name}</strong>{" "}
                    {peer.serves && <Badge>Sends work here</Badge>} {peer.uses && <Badge>Takes work from here</Badge>} {mark && <Badge>{mark}</Badge>}
                    <div className="muted"><code>{peer.id}</code></div>
                    {reach && <div>{reach}</div>}
                    {peer.serves && <button type="button" disabled={busy} onClick={() => void revoke(peer, "serves")}>Stop taking work from it</button>}
                    {peer.uses && <button type="button" disabled={busy} onClick={() => void revoke(peer, "uses")}>Stop sending work to it</button>}
                    <button type="button" disabled={busy} onClick={() => void revoke(peer)}>Unpair</button>
                  </li>
                );
              })}
            </ul>
          )}

          {relay && <RelayRow read={relay} busy={busy} onSet={(on) => void relayTo(on)} />}
          <Row label="Pair a computer" description="Pairing needs both computers on one local network.">
            <button type="button" onClick={onPair}>
              Pair under Self-hosting
            </button>
          </Row>
          <PoolAudit client={client} />
        </>
      )}

      {view === "pairing" && (
        <>
          <h3 className="settings-subhead">Worker mode</h3>
          <Row label="Worker mode" description="Answer the paired computers that may send work here. Off until you turn it on.">
            <input type="checkbox" role="switch" aria-label="Worker mode" checked={mode.enabled} disabled={busy} onChange={(event) => void worker(event.target.checked, battery)} />
          </Row>
          <Row label="Also on battery" sub>
            <input
              type="checkbox"
              aria-label="Also on battery"
              checked={battery}
              disabled={busy}
              onChange={(event) => {
                setOnBattery(event.target.checked);
                if (mode.enabled) void worker(true, event.target.checked);
              }}
            />
          </Row>
          {mode.enabled && (
            <>
              <p role="status">
                {mode.unavailable ? `Not taking work now. ${UNAVAILABLE[mode.unavailable]}` : "Taking work."}
                {mode.addresses.length > 0 && ` Listening at ${mode.addresses.join(", ")}.`}
              </p>
              <button type="button" disabled={busy} onClick={() => void run(async () => { publishWorkerMode(await call<PoolWorkerMode>("pool.worker.pause", { paused: !mode.paused })); })}>
                {mode.paused ? "Resume" : "Pause"}
              </button>
        </>
      )}
      {when && (
        <fieldset>
          <legend>When this computer offers itself</legend>
          {WHEN_CHOICES.map((choice) => (
            <label key={choice.value}>
              <input type="radio" name="pool-worker-when" checked={when.value === choice.value} onChange={() => when.set(choice.value)} /> {choice.label}
            </label>
          ))}
        </fieldset>
      )}
      {rows}
        </>
      )}
    </>
  );
}

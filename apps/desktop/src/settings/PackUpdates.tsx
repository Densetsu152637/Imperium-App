// Settings → Agents and workflow → Workflow packs from outside: check a source for an update, read
// it, then accept or reject it. Sources are added and removed in the command line. Every string of a
// pack is rendered as plain text: no markdown, no links, no HTML.

import { useCallback, useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { PackDiffResult, PackRow } from "@imperium/protocol";
import { Badge, Notice } from "@imperium/ui";

import { callAsUser } from "../daemon/userCall.ts";
import {
  ADD_SOURCE_COMMAND,
  BASELINE_PATH,
  acceptShown,
  canAccept,
  changedCounts,
  diffLines,
  findingsOf,
  messageOf,
  shortHash,
  type Call,
} from "./packUpdatesModel.ts";

/** An older daemon has no `packs.*`: the section then stays away. */
const unsupported = (error: unknown): boolean => /method.?not.?found|unknown method|-32601/i.test(messageOf(error));

export function PackList({
  rows,
  busy,
  onServer,
  onCheck,
  onReview,
}: {
  rows: PackRow[];
  busy: string | null;
  onServer: boolean;
  onCheck: (name: string) => void;
  onReview: (name: string) => void;
}) {
  if (rows.length === 0) {
    return (
      <p className="muted">
        No pack sources. Add one in a terminal: <code>{ADD_SOURCE_COMMAND}</code>
      </p>
    );
  }
  return (
    <ul className="pack-rows">
      {rows.map((row) => (
        <li key={row.name} className="pack-row">
          <div className="pack-row-text">
            <strong>{row.name}</strong>
            <span className="muted">{row.url}</span>
            <span>
              {row.pinned ? `Pinned sha256:${shortHash(row.pinned.hash)} (commit ${shortHash(row.pinned.commit)})` : "Nothing pinned yet"}
            </span>
          </div>
          {row.pending && <Badge tone="warn">Update waiting</Badge>}
          {!onServer && row.pending && (
            <button className="small" disabled={busy !== null} onClick={() => onReview(row.name)} aria-label={`Review update of ${row.name}`}>
              Review update
            </button>
          )}
          {!onServer && (
            <button className="ghost small" disabled={busy !== null} onClick={() => onCheck(row.name)} aria-label={`Check ${row.name} for an update`}>
              {busy === row.name ? "Checking…" : "Check for update"}
            </button>
          )}
        </li>
      ))}
    </ul>
  );
}

export function PackReview({
  row,
  diff,
  ticked,
  busy,
  onTick,
  onAccept,
  onReject,
  onClose,
  onFull,
}: {
  row: PackRow;
  diff: PackDiffResult;
  ticked: boolean;
  busy: boolean;
  onTick: (ticked: boolean) => void;
  onAccept: () => void;
  onReject: () => void;
  onClose: () => void;
  onFull: () => void;
}) {
  const { loosening, notes } = findingsOf(diff);
  return (
    <section className="pack-review" aria-label={`Update of ${row.name}`}>
      <p>
        New version sha256:{shortHash(diff.hash)}. Running sessions keep the old version until they restart.
      </p>
      {loosening.length > 0 && (
        <Notice tone="danger" title="These changes may loosen what agents must do">
          <ul>
            {loosening.map((finding, index) => (
              <li key={index}>
                {finding.path}: {finding.text}
              </li>
            ))}
          </ul>
        </Notice>
      )}
      {notes.length > 0 && (
        <Notice title="Also worth knowing">
          <ul>
            {notes.map((finding, index) => (
              <li key={index}>
                {finding.path}: {finding.text}
              </li>
            ))}
          </ul>
        </Notice>
      )}
      {/* Only the note about no comparison is no file; a pack may name a file the same. */}
      {diff.files.filter((file) => !(file.path === BASELINE_PATH && file.diff === "")).map((file) => {
        const counts = changedCounts(file.diff);
        return (
          <div key={file.path} className="pack-file">
            <h4>
              {file.path}{" "}
              <span className="muted">
                {file.change}
                {/* A shortened diff cannot be counted. */}
                {!diff.truncated && `, +${counts.added} -${counts.removed}`}
              </span>
            </h4>
            {file.diff !== "" && (
              <pre className="review-lines pack-lines" tabIndex={0} aria-label={`Changes of ${file.path}`}>
                {diffLines(file.diff).map((line, index) => (
                  <span key={index} className={`review-line review-line-${line.kind}`}>
                    {line.text || " "}
                  </span>
                ))}
              </pre>
            )}
          </div>
        );
      })}
      {diff.truncated && (
        <p>
          Some lines are left out.{" "}
          <button className="ghost small" disabled={busy} onClick={onFull}>
            Show every line
          </button>
        </p>
      )}
      {loosening.length > 0 && (
        <label className="pack-consent">
          <input type="checkbox" checked={ticked} disabled={busy} onChange={(event) => onTick(event.target.checked)} />
          I read the changes that may loosen what agents must do
        </label>
      )}
      <div className="pack-actions">
        <button className="small" disabled={busy || !canAccept(diff, ticked)} onClick={onAccept}>
          Accept update
        </button>
        <button className="ghost small" disabled={busy} onClick={onReject}>
          Reject
        </button>
        <button className="ghost small" disabled={busy} onClick={onClose}>
          Close
        </button>
      </div>
    </section>
  );
}

interface Review {
  name: string;
  diff: PackDiffResult;
  full: boolean;
}

export function PackUpdates({ client }: { client: DaemonClient }) {
  const [rows, setRows] = useState<PackRow[] | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [ticked, setTicked] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [said, setSaid] = useState<string | null>(null);

  const read = useCallback<Call>((method, params) => client.call(method, params), [client]);
  const decide = useCallback<Call>((method, params) => callAsUser(client, method, params), [client]);

  const load = useCallback(
    () =>
      read<PackRow[]>("packs.list", {})
        .then((next) => setRows(next))
        .catch((failure: unknown) => {
          if (!unsupported(failure)) setError(messageOf(failure));
          setRows(null);
        }),
    [read],
  );
  useEffect(() => void load(), [load]);

  /** Runs one action for `name`, then reads the list again. */
  const run = async (name: string, action: () => Promise<void>) => {
    setBusy(name);
    setError(null);
    setSaid(null);
    try {
      await action();
    } catch (failure) {
      setError(messageOf(failure));
    } finally {
      await load();
      setBusy(null);
    }
  };

  /** Shows the pending diff of `name`; a changed version starts unticked. */
  const showDiff = async (name: string, full: boolean) => {
    const diff = await read<PackDiffResult>("packs.diff", { name, full });
    setTicked((was) => was && review?.diff.hash === diff.hash);
    setReview({ name, diff, full });
  };
  const onReview = (name: string) => {
    // With nothing pinned there is no comparison, so the pack is read in full.
    const first = !rows?.find((row) => row.name === name)?.pinned;
    void run(name, () => showDiff(name, first));
  };

  const onCheck = (name: string) =>
    void run(name, async () => {
      const row = await decide<PackRow>("packs.check", { name });
      if (review?.name === name) setReview(null);
      setSaid(row.pending ? `${name}: an update is waiting for your decision.` : `${name} is up to date.`);
    });

  const onAccept = (current: Review) =>
    void run(current.name, async () => {
      const result = await acceptShown(read, decide, current.name, current.diff, ticked, current.full);
      if (result.outcome === "accepted") {
        setReview(null);
        setSaid(`Accepted the update of ${current.name}. Running sessions keep the old version until they restart.`);
      } else if (result.outcome === "changed") {
        setTicked(false);
        setReview(result.diff && { ...current, diff: result.diff });
        setSaid(`The pending version of ${current.name} changed while you were reading it. Nothing was accepted; read it again.`);
      } else {
        setError(result.message);
      }
    });

  const onReject = (name: string) =>
    void run(name, async () => {
      await decide<PackRow>("packs.reject", { name });
      setReview(null);
      setSaid(`Rejected the update of ${name}; the pinned version is unchanged.`);
    });

  if (!rows && !error) return null;
  // A server's sources are its operator's: the daemon answers no connection's check or decision.
  const onServer = client.daemon?.server === true;
  const reviewed = rows?.find((row) => row.name === review?.name);
  return (
    <section className="card pack-updates" aria-labelledby="pack-updates-title">
      <h3 id="pack-updates-title">Workflow packs from outside</h3>
      {error && (
        <Notice tone="danger" title="Workflow packs">
          {error}
        </Notice>
      )}
      <p className="muted" role="status">
        {said}
      </p>
      {rows && <PackList rows={rows} busy={busy} onServer={onServer} onCheck={onCheck} onReview={onReview} />}
      {!onServer && review && reviewed && (
        <PackReview
          row={reviewed}
          diff={review.diff}
          ticked={ticked}
          busy={busy !== null}
          onTick={setTicked}
          onAccept={() => onAccept(review)}
          onReject={() => onReject(review.name)}
          onClose={() => setReview(null)}
          onFull={() => void run(review.name, () => showDiff(review.name, true))}
        />
      )}
    </section>
  );
}

// The daemon's schedules: what each may do, when it runs next and how its last run ended. Every
// call goes on the user's own connection (`callGated`), so what is made and approved here is the
// user's. Approving shows the fields and sends the hash of exactly those. Names, prompts and
// rules are plain text, never markup.

import { useCallback, useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type {
  EnvironmentInfo,
  ScheduleListResult,
  ScheduleRow,
  ScheduleRunRecord,
  ScheduleTaskFields,
  SchedulesHistoryResult,
} from "@imperium/protocol";
import { EmptyState, Notice, useConfirm } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import { LoadingState } from "../components/LoadingState";
import { callGated, type GatedMethod } from "../daemon/userCall";
import type { ApprovalItem } from "../sessions/approvals";
import {
  awaitsApproval,
  grantLines,
  isConfig,
  lastResult,
  needingYou,
  panelState,
  rowName,
  runsOf,
  statusText,
  stoppable,
  taskFields,
} from "../schedules/model";
import { ScheduleForm } from "../schedules/ScheduleForm";

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** How many runs are read for every row's history and the needs-you banner. */
const RUNS = 200;

export function SchedulesPanel({
  client,
  environments,
  approvals,
  onOpenSession,
}: {
  client: DaemonClient | null;
  environments: EnvironmentInfo[];
  approvals: ApprovalItem[];
  onOpenSession: (sessionId: string) => void;
}) {
  const [listing, setListing] = useState<ScheduleListResult | null>(null);
  const [runs, setRuns] = useState<ScheduleRunRecord[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState<{ row?: ScheduleRow } | null>(null);
  /** The row as it was when its review opened or was last shown again. */
  const [reviewing, setReviewing] = useState<ScheduleRow | null>(null);
  const [history, setHistory] = useState<string | null>(null);
  const [confirmDialog, confirm] = useConfirm();

  const call = useCallback(
    <Result,>(method: GatedMethod, params: unknown = {}): Promise<Result> =>
      client ? callGated<Result>(client, method, params) : Promise.reject(new Error("Imperium Core is not connected")),
    [client],
  );

  const load = useCallback(async () => {
    if (!client) return;
    try {
      const [next, past] = await Promise.all([
        call<ScheduleListResult>("schedules.list"),
        call<SchedulesHistoryResult>("schedules.history", { limit: RUNS }),
      ]);
      setListing(next);
      setRuns(past.runs);
      setLoadError(null);
    } catch (error) {
      setLoadError(message(error));
    }
  }, [client, call]);

  useEffect(() => {
    void load();
    return client?.onNotification((notification) => {
      if (notification.method === "schedule.event") void load();
    });
  }, [client, load]);

  /** One change, then the daemon's list again. True when it was accepted. */
  const act = async (method: GatedMethod, params: unknown): Promise<boolean> => {
    setBusy(true);
    setActionError(null);
    try {
      await call(method, params);
      return true;
    } catch (error) {
      setActionError(message(error));
      return false;
    } finally {
      await load();
      setBusy(false);
    }
  };

  const save = async (fields: ScheduleTaskFields) => {
    const id = editing?.row?.id;
    if (await act(id ? "schedules.update" : "schedules.create", id ? { id, task: fields } : { task: fields })) setEditing(null);
  };

  const remove = async (row: ScheduleRow) => {
    const yes = await confirm({
      title: "Delete this schedule?",
      body: `${rowName(row)} is removed. Its past runs and their sessions stay.`,
      confirmLabel: "Delete",
      tone: "danger",
    });
    if (yes) await act("schedules.delete", { id: row.id });
  };

  const create = () => {
    setActionError(null);
    setEditing({});
  };

  const state = panelState(listing?.schedules ?? null, loadError);
  const paused = listing?.paused === true;
  const waiting = needingYou(runs);
  const rows = listing?.schedules ?? [];
  const current = reviewing ? rows.find((row) => row.id === reviewing.id) : undefined;
  const changed = !!reviewing && current?.hash !== reviewing.hash;

  return (
    <div className="schedules">
      {loadError && (
        <Notice tone="danger">
          {loadError}{" "}
          <button type="button" className="ghost small" onClick={() => void load()}>
            Try again
          </button>
        </Notice>
      )}
      {actionError && !editing && !reviewing && <Notice tone="danger">{actionError}</Notice>}
      {waiting.length > 0 && (
        <Notice tone="warn">{waiting.length === 1 ? "A scheduled run needs you." : `${waiting.length} scheduled runs need you.`}</Notice>
      )}
      {paused && (
        <Notice tone="warn">
          All schedules are paused.{" "}
          <button type="button" className="ghost small" disabled={busy} onClick={() => void act("schedules.kill_switch", { engaged: false })}>
            Resume
          </button>
        </Notice>
      )}
      {state === "loading" && <LoadingState label="Loading schedules" />}
      {state === "empty" && (
        <EmptyState
          className="compact"
          title="No schedules"
          body="A schedule starts an agent on a task at a time you choose."
          action={
            <button type="button" className="primary" onClick={create}>
              New schedule
            </button>
          }
        />
      )}
      {state === "list" && (
        <>
          <button type="button" className="ghost small" onClick={create}>
            New schedule
          </button>
          {!paused && (
            <button type="button" className="ghost small" disabled={busy} onClick={() => void act("schedules.kill_switch", { engaged: true })}>
              Pause all
            </button>
          )}
          <ul aria-label="Schedules">
            {rows.map((row) => {
              const own = runsOf(runs, row.id);
              const name = rowName(row);
              const button = (label: string, onClick: () => void) => (
                <button type="button" className="ghost small" disabled={busy} aria-label={`${label} ${name}`} onClick={onClick}>
                  {label}
                </button>
              );
              return (
                <li key={row.id} aria-label={name}>
                  <strong>{name}</strong>
                  <div>{statusText(row, runs, paused)}</div>
                  <div className="muted">
                    {row.trigger}; {row.next_run ? `next ${row.next_run}` : "no next run"}
                  </div>
                  <div className="muted">
                    {lastResult(row)}; origin {row.origin ?? "config"}; {row.enabled ? "enabled" : "disabled"}
                  </div>
                  {needingYou(own).map((run) => {
                    const asked = approvals.filter((approval) => approval.session_id === run.session_id && approval.withdrawn === undefined);
                    return (
                      <div key={run.run_id}>
                        {asked.map((approval) => (
                          <div key={approval.id}>
                            <div>{approval.summary}</div>
                            {approval.text && <pre>{approval.text}</pre>}
                          </div>
                        ))}
                        {run.reason && <div>{run.reason}</div>}
                        {run.session_id && button("Open approval for", () => onOpenSession(run.session_id!))}
                      </div>
                    );
                  })}
                  {awaitsApproval(row) && button("Review and approve", () => (setActionError(null), setReviewing(row)))}
                  {button("Run now", () => void act("schedules.run", { id: row.id }))}
                  {stoppable(own).map((run) => (
                    <span key={run.run_id}>{button("Stop", () => void act("schedules.stop", { run_id: run.run_id }))}</span>
                  ))}
                  {isConfig(row) ? (
                    <div className="muted">Read-only: change its [[schedules]] entry in your configuration file and restart the daemon.</div>
                  ) : (
                    <>
                      {button(row.enabled ? "Disable" : "Enable", () => void act("schedules.enable", { id: row.id, enabled: !row.enabled }))}
                      {row.task && button("Edit", () => (setActionError(null), setEditing({ row })))}
                      {button("Delete", () => void remove(row))}
                    </>
                  )}
                  <button
                    type="button"
                    className="ghost small"
                    aria-expanded={history === row.id}
                    aria-label={`History of ${name}`}
                    onClick={() => setHistory(history === row.id ? null : row.id)}
                  >
                    History
                  </button>
                  {history === row.id && (
                    <ul aria-label={`Runs of ${name}`}>
                      {own.length === 0 && <li className="muted">No runs yet.</li>}
                      {own.map((run) => (
                        <li key={run.run_id}>
                          {run.status} {run.started_at ?? ""} {run.reason ?? ""}{" "}
                          {run.session_id && (
                            <button type="button" className="ghost small" onClick={() => onOpenSession(run.session_id!)}>
                              Open session
                            </button>
                          )}
                        </li>
                      ))}
                    </ul>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
      {editing && (
        <ScheduleForm task={editing.row?.task} environments={environments} error={actionError} busy={busy} onSave={(fields) => void save(fields)} onClose={() => setEditing(null)} />
      )}
      {reviewing && (
        <Dialog
          label="Approve schedule"
          title={`Approve ${rowName(reviewing)}`}
          onClose={() => setReviewing(null)}
          notice={
            changed ? (
              <Notice tone="warn">This task changed after you opened it. Read the new fields before approving.</Notice>
            ) : actionError ? (
              <Notice tone="danger">{actionError}</Notice>
            ) : undefined
          }
          footer={
            <>
              <button type="button" className="ghost" onClick={() => setReviewing(null)}>
                Cancel
              </button>
              {changed ? (
                <button type="button" className="primary" onClick={() => (current && awaitsApproval(current) ? (setActionError(null), setReviewing(current)) : setReviewing(null))}>
                  Show the new fields
                </button>
              ) : (
                <button
                  type="button"
                  className="primary"
                  disabled={busy}
                  onClick={() =>
                    void act("schedules.approve", { id: reviewing.id, hash: reviewing.hash }).then((done) => (done ? setReviewing(null) : undefined))
                  }
                >
                  Approve
                </button>
              )}
            </>
          }
        >
          {reviewing.task ? (
            <>
              <ul>
                {grantLines(reviewing.task).map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
              <dl>
                {taskFields(reviewing.task).map(([label, value]) => (
                  <div key={label}>
                    <dt>{label}</dt>
                    <dd>
                      <pre>{value}</pre>
                    </dd>
                  </div>
                ))}
              </dl>
            </>
          ) : (
            <p>The daemon sent no fields for this task, so there is nothing to approve here.</p>
          )}
        </Dialog>
      )}
      {confirmDialog}
    </div>
  );
}

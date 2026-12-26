// Worktrees: every git worktree of the repositories the environments use, whoever made it, by
// repository, with how far each is from its base line, whether it has uncommitted changes and
// the disk it takes. Per row: Open (a new session on it), Sync (bring the base line's new commits
// in), Merge (into where its owner works, dry run first) and Remove (confirmed; a worktree that
// holds work offers "Remove anyway"). The four daemon calls are the user's own, so they go through
// the app's own connection (`callAsUser`).

import { GitBranch, GitMerge, FolderOpen, RefreshCw, RefreshCcw, Trash2 } from "lucide-react";
import { Fragment, useCallback, useEffect, useState } from "react";
import type {
  WorktreeInfo,
  WorktreesListResult,
  WorktreesMergeResult,
  WorktreesRemoveResult,
  WorktreesSyncResult,
} from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge, EmptyState, Notice } from "@imperium/ui";
import { DetailTip } from "../components/DetailTip";
import { Dialog } from "../components/Dialog";
import { IconButton } from "../components/IconButton";
import { LoadingState } from "../components/LoadingState";
import { callAsUser } from "../daemon/userCall";
import { ServerUnavailable } from "../shared/ServerUnavailable";
import { MergeDialog } from "../sessions/MergeDialog";
import { actionsFor, blockedLines, distance, folderName, formatBytes, groupByRepo, holdsWork, ownerLabel, shortRepo } from "../worktrees/model";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

type Asking =
  | { kind: "remove"; row: WorktreeInfo; error: string | null; busy: boolean }
  | { kind: "merge"; row: WorktreeInfo; result: WorktreesMergeResult | null; error: string | null; busy: boolean }
  | { kind: "sync"; row: WorktreeInfo; result: WorktreesSyncResult | null; error: string | null; busy: boolean };

type Props = {
  client: DaemonClient | null;
  /** The environment the sessions list is scoped to; the panel then shows only its repositories. */
  environmentId: string | null;
  /** Starts a session on the worktree's folder. */
  onOpen: (row: WorktreeInfo) => void;
};

export function WorktreesPanel(props: Props) {
  if (props.client?.daemon?.server === true) {
    return (
      <ServerUnavailable>
        A server lists, merges and removes worktrees for no connection. Merge a session's branch from the session itself, or use Git on the
        server.
      </ServerUnavailable>
    );
  }
  return <LocalWorktrees {...props} />;
}

function LocalWorktrees({ client, environmentId, onOpen }: Props) {
  const [rows, setRows] = useState<WorktreeInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState<Asking | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(() => {
    if (!client) return;
    setLoading(true);
    callAsUser<WorktreesListResult>(client, "worktrees.list", {})
      .then((result) => {
        setRows(result.worktrees);
        setError(null);
      })
      .catch((reason: unknown) => setError(message(reason)))
      .finally(() => setLoading(false));
  }, [client]);
  useEffect(load, [load]);

  if (!client) return <EmptyState className="compact" title="Not connected" body="Worktrees appear once Imperium Core is connected." />;
  if (!rows) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState label="Listing worktrees…" />;

  const groups = groupByRepo(rows, environmentId);

  const askRemove = (row: WorktreeInfo) => setAsking({ kind: "remove", row, error: null, busy: false });

  const remove = (row: WorktreeInfo, force: boolean) => {
    setAsking({ kind: "remove", row, error: null, busy: true });
    callAsUser<WorktreesRemoveResult>(client, "worktrees.remove", { path: row.path, force })
      .then(() => {
        setAsking(null);
        load();
      })
      .catch((reason: unknown) => setAsking({ kind: "remove", row, error: message(reason), busy: false }));
  };

  const askMerge = (row: WorktreeInfo) => {
    setAsking({ kind: "merge", row, result: null, error: null, busy: true });
    callAsUser<WorktreesMergeResult>(client, "worktrees.merge", { path: row.path, dry_run: true, archive_branch: false })
      .then((result) => setAsking({ kind: "merge", row, result, error: null, busy: false }))
      .catch((reason: unknown) => setAsking({ kind: "merge", row, result: null, error: message(reason), busy: false }));
  };

  const merge = (row: WorktreeInfo, archiveBranch: boolean) => {
    setAsking({ kind: "merge", row, result: null, error: null, busy: true });
    callAsUser<WorktreesMergeResult>(client, "worktrees.merge", { path: row.path, dry_run: false, archive_branch: archiveBranch })
      .then((result) => {
        setAsking({ kind: "merge", row, result, error: null, busy: false });
        load();
      })
      .catch((reason: unknown) => setAsking({ kind: "merge", row, result: null, error: message(reason), busy: false }));
  };

  const askSync = (row: WorktreeInfo) => {
    setAsking({ kind: "sync", row, result: null, error: null, busy: true });
    callAsUser<WorktreesSyncResult>(client, "worktrees.sync", { path: row.path, dry_run: true })
      .then((result) => setAsking({ kind: "sync", row, result, error: null, busy: false }))
      .catch((reason: unknown) => setAsking({ kind: "sync", row, result: null, error: message(reason), busy: false }));
  };

  const sync = (row: WorktreeInfo) => {
    setAsking({ kind: "sync", row, result: null, error: null, busy: true });
    callAsUser<WorktreesSyncResult>(client, "worktrees.sync", { path: row.path, dry_run: false })
      .then((result) => {
        setAsking({ kind: "sync", row, result, error: null, busy: false });
        load();
      })
      .catch((reason: unknown) => setAsking({ kind: "sync", row, result: null, error: message(reason), busy: false }));
  };

  return (
    <div className="resources worktrees">
      {error && <Notice tone="warn">{error}</Notice>}
      {groups.length === 0 ? (
        <EmptyState
          className="compact"
          title="No worktrees"
          body="Git worktrees of your environments appear here."
          action={
            <button type="button" className="small" onClick={load} disabled={loading}>
              <RefreshCw aria-hidden="true" /> {loading ? "Refreshing…" : "Refresh"}
            </button>
          }
        />
      ) : (
        <div className="worktrees-refresh">
          {/* While it refreshes the button stays (aria-disabled, presses ignored) and the words beside it say so. */}
          <IconButton icon={RefreshCw} size="sm" label="Refresh" aria-disabled={loading} onClick={() => !loading && load()} />
          {loading && (
            <span className="muted" role="status">
              Refreshing…
            </span>
          )}
        </div>
      )}
      {groups.map((group) => (
        <section key={group.repo} className="resource-section" aria-label={group.repo}>
          <h3>
            <GitBranch aria-hidden={true} /> <DetailTip details={[group.repo === shortRepo(group.repo) ? null : group.repo]}>{shortRepo(group.repo)}</DetailTip>
          </h3>
          <table className="table compact worktree-table">
            <thead>
              <tr>
                <th>Worktree</th>
                <th>Made by</th>
                <th>Base line</th>
                <th>State</th>
                <th>Size</th>
                <th aria-label="Actions" />
              </tr>
            </thead>
            <tbody>
              {group.rows.map((row) => {
                const actions = actionsFor(row);
                const reasons = blockedLines(actions);
                const state = row.dirty ? <Badge tone="warn">Uncommitted</Badge> : <Badge tone="ok">Clean</Badge>;
                const size = row.main ? "" : formatBytes(row.bytes, row.bytes_capped);
                return (
                  <Fragment key={row.path}>
                    <tr>
                      <td>
                        <DetailTip details={[row.path]}>{row.main ? row.branch ?? "main checkout" : (row.branch ?? folderName(row.path))}</DetailTip>
                        {/* In a side column the four middle columns give way; what they say is this line. */}
                        <span className="cell-sub worktree-sub">
                          {state} {[ownerLabel(row), distance(row), size].filter(Boolean).join(" · ")}
                        </span>
                      </td>
                      <td>{ownerLabel(row)}</td>
                      <td>{distance(row)}</td>
                      <td>{state}</td>
                      <td>{size}</td>
                      {/* An action that cannot run stays focusable (aria-disabled): its reason is the words under the row and its tooltip. */}
                      <td className="worktree-actions">
                        <IconButton icon={FolderOpen} size="sm" label="Open" tooltip="Open: start a session on this worktree" onClick={() => onOpen(row)} />
                        <IconButton
                          icon={RefreshCcw}
                          size="sm"
                          label="Sync…"
                          tooltip={actions.sync.enabled ? "Sync: bring the base line's new commits into this worktree" : actions.sync.reason}
                          aria-disabled={!actions.sync.enabled}
                          onClick={() => actions.sync.enabled && askSync(row)}
                        />
                        <IconButton
                          icon={GitMerge}
                          size="sm"
                          label="Merge…"
                          tooltip={actions.merge.enabled ? "Merge: apply this worktree's changes where its owner works" : actions.merge.reason}
                          aria-disabled={!actions.merge.enabled}
                          onClick={() => actions.merge.enabled && askMerge(row)}
                        />
                        <IconButton
                          icon={Trash2}
                          size="sm"
                          variant="danger"
                          label="Remove…"
                          tooltip={actions.remove.enabled ? "Remove the worktree (its branch stays)" : actions.remove.reason}
                          aria-disabled={!actions.remove.enabled}
                          onClick={() => actions.remove.enabled && askRemove(row)}
                        />
                      </td>
                    </tr>
                    {/* Why an action of this row cannot run, in words (docs/22: not only in a tooltip), on a
                        row of its own as wide as the table: in the name's column each line wrapped to a word or two. */}
                    {reasons.length > 0 && (
                      <tr className="worktree-reasons">
                        <td colSpan={6}>
                          {reasons.map((line) => (
                            <span key={line} className="worktree-reason">
                              {line}
                            </span>
                          ))}
                        </td>
                      </tr>
                    )}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        </section>
      ))}

      {asking?.kind === "remove" && (
        <Dialog
          label="Remove worktree"
          title={`Remove ${asking.row.branch ?? folderName(asking.row.path)}`}
          onClose={() => setAsking(null)}
          notice={asking.error ? <Notice tone="danger">{asking.error}</Notice> : undefined}
          footer={
            <>
              <button type="button" className="ghost" onClick={() => setAsking(null)}>
                Cancel
              </button>
              <button
                type="button"
                className={holdsWork(asking.row) ? "danger" : "primary"}
                disabled={asking.busy}
                onClick={() => remove(asking.row, holdsWork(asking.row))}
              >
                {asking.busy ? "Removing…" : holdsWork(asking.row) ? "Remove anyway" : "Remove"}
              </button>
            </>
          }
        >
          <p>
            Removes the folder <code>{asking.row.path}</code>. The branch stays.
          </p>
          {holdsWork(asking.row) && (
            <Notice tone="warn">
              {[
                asking.row.dirty ? "It has uncommitted changes, which are lost." : "",
                asking.row.ahead > 0 ? `It has ${asking.row.ahead} commit${asking.row.ahead === 1 ? "" : "s"} its base line lacks; they stay on the branch.` : "",
              ]
                .filter(Boolean)
                .join(" ")}
            </Notice>
          )}
        </Dialog>
      )}

      {asking?.kind === "merge" && (
        <MergeDialog
          key={asking.row.path}
          branchTitle={asking.row.branch ?? folderName(asking.row.path)}
          result={asking.result?.merge ?? null}
          error={asking.error}
          busy={asking.busy}
          onMerge={(archiveBranch) => merge(asking.row, archiveBranch)}
          onClose={() => setAsking(null)}
        />
      )}

      {asking?.kind === "sync" && (
        <Dialog
          label="Sync worktree"
          title={`Bring ${asking.row.branch ?? folderName(asking.row.path)} up to date`}
          onClose={() => setAsking(null)}
          notice={asking.error ? <Notice tone="danger">{asking.error}</Notice> : undefined}
          footer={
            <>
              <button type="button" className="ghost" onClick={() => setAsking(null)}>
                {asking.result?.synced ? "Close" : "Cancel"}
              </button>
              {!asking.result?.synced && (
                <button
                  type="button"
                  className="primary"
                  disabled={
                    asking.busy ||
                    !asking.result ||
                    !!asking.result.nothing_to_sync ||
                    asking.result.repos.some((repo) => repo.conflicts.length > 0 || repo.skipped_secrets.length > 0 || repo.error)
                  }
                  onClick={() => sync(asking.row)}
                >
                  {asking.busy ? "Working…" : "Sync"}
                </button>
              )}
            </>
          }
        >
          {asking.result ? (
            <>
              <Notice tone={asking.result.synced ? "ok" : asking.result.nothing_to_sync ? "info" : "warn"}>
                {asking.result.synced
                  ? "The base line's new changes were written into the worktree, uncommitted."
                  : (asking.result.nothing_to_sync ??
                    (asking.result.repos.some((repo) => repo.conflicts.length > 0 || repo.skipped_secrets.length > 0)
                      ? "Not synced: files conflict or hold secrets. Nothing was written."
                      : "Syncing writes these files into the worktree, uncommitted."))}
              </Notice>
              <ul>
                {asking.result.repos.flatMap((repo) => [
                  ...repo.conflicts.map((path) => <li key={`c:${path}`}>Conflict: {path}</li>),
                  ...repo.skipped_secrets.map((path) => <li key={`s:${path}`}>Secret file, never synced: {path}</li>),
                  ...repo.changed.map((path) => <li key={`m:${path}`}>Changed: {path}</li>),
                ])}
              </ul>
            </>
          ) : (
            !asking.error && <p className="muted">Working out what would change…</p>
          )}
        </Dialog>
      )}
    </div>
  );
}

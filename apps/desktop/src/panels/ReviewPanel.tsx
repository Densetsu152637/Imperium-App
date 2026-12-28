// The review pane: the files the open session changed since one of its
// checkpoints (the session's start by default), each as a unified diff whose hunks are accepted
// (kept, and no longer shown) or rejected (reverted in the working tree). Under the files, a
// commit message prefilled from the session's title, *Commit*, and *Open pull request*; both ask
// before running unless a permission rule allows them. The checkpoint picker's menu also rewinds
// the session to a checkpoint (files, conversation, or both). A row's *Open file* shows the file in
// the Files panel at its first changed line; that panel's *Show diff* (`openDiff`) shows the row's first changed line here.

import { FileText, History, RefreshCw } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { createPortal } from "react-dom";
import type { ReviewFile, SessionReviewResult } from "@imperium/protocol";

import { EmptyState, Notice } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { ReturnedFiles } from "./HandoverControls";
import { LoadingState } from "../components/LoadingState";
import { Menu, type MenuItem } from "../components/Menu";
import { Select } from "../components/Select";
import type { DaemonClient, SessionState } from "@imperium/client";
import { onOpenRequest, openAt, takeDiffRequest } from "../files/openAt.ts";
import { checkpointLabel, filesIn, revealOffset, reviewBlocked, reviewRailOffset } from "../review/review";
import { changedFileAt, firstChangedLine, linkResolver, onLinkResolver, reviewPath } from "../sessions/links.ts";
import { ReviewCommit } from "./review/ReviewCommit";
import { ReviewEvidence } from "./review/ReviewEvidence";
import { ReviewFileView } from "./review/ReviewFiles";
import { useHunkAction, useReviewState, useRewind, useRewindItems, useRun, useShipActions, type ReviewState } from "./review/reviewHooks";

/** The bar: the checkpoint the review is since, Refresh, and the rewind menu. */
function ReviewBar({
  review,
  checkpoints,
  firstTurn,
  rewindItems,
  busy,
  onSince,
  onRefresh,
}: {
  review: SessionReviewResult | null;
  checkpoints: SessionReviewResult["checkpoints"];
  firstTurn: number | null;
  rewindItems: MenuItem[];
  busy: boolean;
  onSince: (since: number | null) => void;
  onRefresh: () => void;
}) {
  const sinceId = useId();
  return (
    <div className="review-bar">
      <div className="review-since">
        {checkpoints.length === 0 ? (
          // Nothing to choose from yet: the words, not a select that cannot open.
          <span>Since the session's start</span>
        ) : (
          <>
            <label htmlFor={sinceId}>Since</label>
            <Select
              id={sinceId}
              value={review?.since != null ? String(review.since) : ""}
              options={checkpoints.map((checkpoint) => ({
                value: String(checkpoint.number),
                label: checkpointLabel(checkpoint, checkpoint.number === firstTurn),
              }))}
              onChange={(value) => onSince(value ? Number(value) : null)}
              placeholder="the session's start"
              aria-label="Review changes since this checkpoint"
            />
          </>
        )}
      </div>
      <span className="review-bar-tools">
        <IconButton icon={RefreshCw} label="Refresh the review" tooltip="Refresh" onClick={onRefresh} />
        {rewindItems.length > 0 && !busy && <Menu label="Rewind to a checkpoint" icon={History} items={rewindItems} />}
      </span>
    </div>
  );
}

/** Why the session cannot be reviewed. */
function NoReview({ reason }: { reason: string | null | undefined }) {
  return (
    <EmptyState
      className="compact"
      title="No review"
      body={reason ? `${reason.replace(/\.$/, "")}.` : "This session has no checkpoints."}
    />
  );
}

/** Opens a changed file in the Files panel at its first changed line; the reason when it does not open. */
async function openChanged(file: ReviewFile): Promise<string | null> {
  const resolver = linkResolver();
  if (!resolver) return `${file.path} did not open: Imperium Core is not connected.`;
  const verdict = await resolver.resolveNow(reviewPath(file));
  // Another session was opened meanwhile: the file is not one of its own.
  if (linkResolver() !== resolver) return null;
  if (verdict.kind !== "file") return `${file.path} did not open: ${verdict.reason}`;
  openAt(verdict.root, verdict.path, firstChangedLine(file));
  return null;
}

type Rows = RefObject<HTMLUListElement | null>;

/**
 * *Open file* of the changed file in row `index`, drawn into the row's own tools (its first
 * `.review-tools`). A portal, because the row's component is being rewritten by the open UIX/5
 * change; it becomes one of the row's tools once that is in.
 */
function OpenFileTool({ rows, index, file, onResult }: { rows: Rows; index: number; file: ReviewFile; onResult: (problem: string | null) => void }) {
  const [tools, setTools] = useState<Element | null>(null);
  useLayoutEffect(() => setTools(rows.current?.children.item(index)?.querySelector(".review-tools") ?? null));
  if (!tools) return null;
  return createPortal(
    <IconButton
      icon={FileText}
      size="sm"
      className="row-tool"
      label="Open file"
      tooltip="Open the file in the Files panel, at its first change"
      onClick={(event) => {
        // The row's own click folds it.
        event.preventDefault();
        void openChanged(file).then(onResult);
      }}
    />,
    tools,
  );
}

/**
 * Brings a changed file's first changed line into view, its row unfolded (a `details`, or a button
 * that says it is folded) and the keyboard on the row's name. The name goes to the panel's top with
 * the diff under it, unless the panel is too low to show the line then; nothing moves when both
 * already show (`revealOffset`).
 */
function showRow(row: Element | null | undefined): void {
  if (!row) return;
  const details = row.querySelector("details");
  if (details) details.open = true;
  row.querySelector<HTMLElement>('button[aria-expanded="false"]')?.click();
  const name = row.querySelector<HTMLElement>("summary, button");
  name?.focus({ preventScroll: true });
  // After the row is drawn unfolded. No smooth scrolling: the lines are there at once (reduced motion included).
  requestAnimationFrame(() => {
    const scroller = row.closest<HTMLElement>(".panel-body");
    if (!scroller) return;
    const line = row.querySelector(".review-line-add, .review-line-del") ?? name ?? row;
    const heading = name ?? row;
    const body = scroller.getBoundingClientRect();
    scroller.scrollBy({ top: revealOffset(body, heading.getBoundingClientRect(), line.getBoundingClientRect()), behavior: "instant" });

    // The loaded diff can be ready after the workspace's first reveal. Its body scroll
    // positions the row, but an overflowing rail can still hide the pane entirely.
    const rail = scroller.closest<HTMLElement>(".split-column.rail");
    const pane = scroller.closest(".panel");
    if (!rail || !pane) return;
    const top = rail.getBoundingClientRect().top + rail.clientTop;
    const bounds = { top, bottom: top + rail.clientHeight };
    const lineBox = line.getBoundingClientRect();
    const headingBox = heading.getBoundingClientRect();
    const visibleHeading = headingBox.top >= body.top && headingBox.bottom <= body.bottom ? headingBox : lineBox;
    const cell = pane.parentElement;
    const grip = [cell, cell?.previousElementSibling]
      .map((candidate) => candidate?.querySelector(":scope > .divider-column")?.getBoundingClientRect())
      .find((rect) => rect && rect.width > 0 && rect.height > 0);
    const offset = reviewRailOffset(bounds, pane.getBoundingClientRect(), visibleHeading, lineBox, grip);
    if (offset) rail.scrollBy({ top: offset, behavior: "instant" });
  });
}

/** Takes the diffs asked for (`openDiff`) and shows each one's row. True when the last one has no row. */
function useDiffRequests({ review, since, setSince }: ReviewState, sessionId: string | null, rows: Rows): boolean {
  const resolver = useSyncExternalStore(onLinkResolver, linkResolver, linkResolver);
  const [wanted, setWanted] = useState<string | null>(null);
  const [absent, setAbsent] = useState(false);
  /** The review on screen when the checkpoint was changed for a request: the one that follows holds the answer. */
  const outdated = useRef<SessionReviewResult | null>(null);

  useEffect(() => {
    setWanted(null);
    setAbsent(false);
  }, [sessionId]);
  useEffect(() => {
    const take = () => {
      const path = takeDiffRequest();
      if (path === null) return;
      setAbsent(false);
      setWanted(path);
    };
    take();
    return onOpenRequest(take);
  }, []);

  useEffect(() => {
    if (wanted === null || !review || !resolver || review === outdated.current) return;
    // *Changed in this session* counts from the session's start, so the row is looked for there.
    if (since !== null) {
      outdated.current = review;
      setSince(null);
      return;
    }
    let live = true;
    void changedFileAt(review.files, wanted, resolver).then((found) => {
      if (!live) return;
      setWanted(null);
      setAbsent(found === null);
      if (found) showRow(rows.current?.children.item(review.files.indexOf(found)));
    });
    return () => {
      live = false;
    };
  }, [wanted, review, resolver, since, setSince, rows]);
  return absent;
}

/** The review pane of the open session, under any files another computer sent back. */
export function ReviewPanel(props: Parameters<typeof ReviewPane>[0]) {
  const sessionId = props.session?.summary.session_id;
  return (
    <>
      {sessionId && <ReturnedFiles key={sessionId} sessionId={sessionId} />}
      <ReviewPane {...props} />
    </>
  );
}

function ReviewPane({
  session,
  client,
  onOpenSession,
}: {
  session: SessionState | null;
  client: DaemonClient | null;
  /** Opens a session (the fork a conversation rewind makes). */
  onOpenSession?: (sessionId: string) => void;
}) {
  const sessionId = session?.summary.session_id ?? null;
  const busy = session?.busy ?? false;
  const [repo, setRepo] = useState<string | null>(null);
  const state = useReviewState(client, sessionId, busy);
  const { review, error, notice, command, pending, commitMessage, load } = state;
  const { working, run } = useRun(state.setError);
  const actOnHunk = useHunkAction(client, sessionId, state, run);
  const rows = useRef<HTMLUListElement>(null);
  const diffAbsent = useDiffRequests(state, sessionId, rows);

  const repos = review?.repos ?? [];
  const chosenRepo = repo && repos.includes(repo) ? repo : (repos[0] ?? null);
  const files = review?.files ?? [];
  const repoFiles = chosenRepo ? filesIn(files, chosenRepo) : [];
  const [evidence, setEvidence] = useState("");
  const { commit, openPullRequest } = useShipActions(client, sessionId, chosenRepo, state, run, evidence);
  const rewind = useRewind(client, sessionId, state, run, onOpenSession);
  const { items: rewindItems, checkpoints, firstTurn } = useRewindItems(state, rewind, sessionId, client);

  // Why Accept, Reject, Commit and Open pull request cannot run now, in words (reviewBlocked).
  const blocked = reviewBlocked(busy, working);

  if (!session || !client) {
    return <EmptyState className="compact" title="No session open" body="Open a session to review what it changed." />;
  }
  if (review && !review.available) return <NoReview reason={review.reason} />;

  return (
    <div className="review">
      <ReviewBar
        review={review}
        checkpoints={checkpoints}
        firstTurn={firstTurn}
        rewindItems={rewindItems}
        busy={busy}
        onSince={state.setSince}
        onRefresh={() => void load()}
      />
      {error && <Notice tone="danger">{error}</Notice>}
      {notice && <Notice tone={notice.tone}>{notice.text}</Notice>}
      {diffAbsent && <Notice tone="info">That file has no changes left to review.</Notice>}
      {!review && !error && !busy && <LoadingState inline label="Loading changes…" />}
      {review && files.length === 0 && (
        <EmptyState
          className="compact"
          title="No changes to review"
          body={
            checkpoints.length === 0
              ? "A checkpoint is recorded before each turn that changes files."
              : "No changes left to review since this checkpoint."
          }
        />
      )}
      {/* Always drawn while there are files, empty when nothing is blocked: its height is kept, so the rows
          do not move under the pointer each time an Accept or Reject starts and ends. */}
      {files.length > 0 && (
        <p className="muted review-reason" role="status">
          {blocked}
        </p>
      )}
      <ul ref={rows} className="review-files" aria-label="Changed files">
        {files.map((file) => (
          <ReviewFileView
            key={`${file.repo}\u0000${file.path}`}
            file={file}
            showRepo={repos.length > 1}
            disabled={working || busy}
            onAct={(hunk, action) => void actOnHunk(file, hunk, action)}
          />
        ))}
      </ul>
      {files.map(
        (file, index) =>
          file.status !== "deleted" && (
            <OpenFileTool key={`${file.repo}\u0000${file.path}`} rows={rows} index={index} file={file} onResult={state.setError} />
          ),
      )}
      {repoFiles.length > 0 && client && sessionId && <ReviewEvidence key={`${sessionId} ${chosenRepo}`} client={client} sessionId={sessionId} files={repoFiles} onText={setEvidence} />}
      {repoFiles.length > 0 && (
        <ReviewCommit
          repos={repos}
          chosenRepo={chosenRepo}
          onRepo={setRepo}
          commitMessage={commitMessage}
          onMessage={(text) => {
            state.setCommitMessage(text);
            state.setEdited(true);
          }}
          pending={pending}
          onCancelPending={() => state.setPending(null)}
          working={working}
          busy={busy}
          onCommit={(confirmed) => void commit(confirmed)}
          onOpenPullRequest={(confirmed) => void openPullRequest(confirmed)}
        />
      )}
      {command && (
        <pre className="review-command" aria-label="Commands to open the pull request">
          {command}
        </pre>
      )}
    </div>
  );
}

// The review pane's state, reads and actions as hooks: what the daemon says changed, and what the
// user does about it (accept or reject a hunk, commit, open a pull request, rewind).

import { useCallback, useEffect, useMemo, useState } from "react";
import { History, Undo2 } from "lucide-react";
import type {
  ReviewFile,
  RewindMode,
  SessionReviewCommitResult,
  SessionReviewHunkResult,
  SessionReviewPullRequestResult,
  SessionReviewResult,
  SessionRewindResult,
} from "@imperium/protocol";

import type { NoticeTone } from "@imperium/ui";
import type { DaemonClient } from "@imperium/client";
import { type Caller, wideningCaller, callGated } from "../../daemon/userCall";
import { checkpointLabel } from "../../review/review";

/** The text of a failure, whatever was thrown. */
export function message(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

/** Something waiting for a yes: a commit or a pull request the permission rules ask about. */
export type Pending = { kind: "commit"; files: string[] } | { kind: "pr" };

/** The state of one session's review: the daemon's answer and the user's drafts and notices. */
export function useReviewState(client: DaemonClient | null, sessionId: string | null, busy: boolean) {
  const [since, setSince] = useState<number | null>(null);
  const [review, setReview] = useState<SessionReviewResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ tone: NoticeTone; text: string } | null>(null);
  const [commitMessage, setCommitMessage] = useState("");
  const [edited, setEdited] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [command, setCommand] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!client || !sessionId) return;
    try {
      const result = await client.call<SessionReviewResult>("session.review", {
        session_id: sessionId,
        since,
      });
      setReview(result);
      setError(null);
    } catch (failure) {
      setError(message(failure));
    }
  }, [client, sessionId, since]);

  // A new session starts from its own start.
  useEffect(() => {
    setSince(null);
    setReview(null);
    setNotice(null);
    setPending(null);
    setCommand(null);
    setEdited(false);
  }, [sessionId]);

  // Read again when the session settles after a turn, and when it records a checkpoint.
  useEffect(() => {
    if (!busy) void load();
  }, [load, busy]);
  useEffect(() => {
    if (!client || !sessionId) return;
    return client.onNotification((notification) => {
      const params = notification.params as { session_id?: string } | undefined;
      if (notification.method === "session.checkpoint" && params?.session_id === sessionId) void load();
    });
  }, [client, sessionId, load]);

  useEffect(() => {
    if (!edited) setCommitMessage(review?.suggested_message ?? "");
  }, [review?.suggested_message, edited]);

  return {
    since, setSince, review, setReview, error, setError, notice, setNotice,
    commitMessage, setCommitMessage, edited, setEdited, pending, setPending, command, setCommand, load,
  };
}

/** The review state the actions read and change. */
export type ReviewState = ReturnType<typeof useReviewState>;

/** Runs a piece of work with `working` set and its failure shown as the pane's error. */
export function useRun(setError: (text: string | null) => void) {
  const [working, setWorking] = useState(false);
  const run = async (work: () => Promise<void>) => {
    setWorking(true);
    setError(null);
    try {
      await work();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setWorking(false);
    }
  };
  return { working, run };
}

type Run = ReturnType<typeof useRun>["run"];

/** Accepting or rejecting one hunk (or a whole file): the daemon answers with the file's new state. */
export function useHunkAction(client: DaemonClient | null, sessionId: string | null, state: ReviewState, run: Run) {
  const { review, setReview } = state;
  return (file: ReviewFile, hunk: string, action: "accept" | "reject") =>
    run(async () => {
      const params = {
        session_id: sessionId,
        since: review?.since ?? null,
        repo: file.repo,
        path: file.path,
        hunk,
        action,
      };
      // Rejecting reverts files, the user's own call; accepting is not.
      const result = await (action === "reject"
        ? callGated<SessionReviewHunkResult>(client!, "session.review_hunk", params)
        : client!.call<SessionReviewHunkResult>("session.review_hunk", params));
      setReview((current) => {
        if (!current) return current;
        const others = current.files.filter((f) => !(f.repo === file.repo && f.path === file.path));
        const index = current.files.findIndex((f) => f.repo === file.repo && f.path === file.path);
        const next = result.file ? [...others.slice(0, index), result.file, ...others.slice(index)] : others;
        return { ...current, files: next };
      });
    });
}

/** Committing and opening a pull request; each asks first (`confirmed` false), then runs on a yes. */
export function useShipActions(
  client: DaemonClient | null,
  sessionId: string | null,
  chosenRepo: string | null,
  state: ReviewState,
  run: Run,
  /** Added to a pull request's body; empty leaves it out. */
  evidence = "",
) {
  const { review, commitMessage, setPending, setEdited, setNotice, setCommand, load } = state;
  const commit = (confirmed: boolean) =>
    run(async () => {
      if (!chosenRepo) return;
      // Confirming is the user's own call (`wideningCaller`); asking is anyone's.
      const caller: Caller = confirmed ? wideningCaller(client!) : client!;
      const result = await caller.call<SessionReviewCommitResult>("session.review_commit", {
        session_id: sessionId,
        since: review?.since ?? null,
        repo: chosenRepo,
        message: commitMessage,
        confirmed,
      });
      if (result.needs_confirmation) {
        setPending({ kind: "commit", files: result.files });
        return;
      }
      setPending(null);
      setEdited(false);
      setNotice({
        tone: "ok",
        text: `Committed ${result.files.length} file${result.files.length === 1 ? "" : "s"} as ${result.commit?.slice(0, 10) ?? "a new commit"}.`,
      });
      await load();
    });

  const openPullRequest = (confirmed: boolean) =>
    run(async () => {
      if (!chosenRepo) return;
      const [title, ...body] = commitMessage.split("\n");
      // Confirming pushes and opens the pull request with the user's gh login: the user's own call.
      const caller: Caller = confirmed ? wideningCaller(client!) : client!;
      const result = await caller.call<SessionReviewPullRequestResult>("session.review_pull_request", {
        session_id: sessionId,
        repo: chosenRepo,
        title: title ?? "",
        body: [body.join("\n").trim(), evidence].filter(Boolean).join("\n\n"),
        base: null,
        confirmed,
      });
      if (result.needs_confirmation) {
        setPending({ kind: "pr" });
        setCommand(result.command);
        return;
      }
      setPending(null);
      if (result.opened) {
        setCommand(null);
        setNotice({ tone: "ok", text: result.url ? `Opened ${result.url}` : `Opened a pull request from ${result.branch}.` });
      } else {
        setCommand(result.command);
        setNotice({ tone: "warn", text: "GitHub's gh is not installed: run these commands to open the pull request." });
      }
    });
  return { commit, openPullRequest };
}

/** Rewinding the session to a checkpoint; a conversation rewind may fork a new session. */
export function useRewind(
  client: DaemonClient | null,
  sessionId: string | null,
  state: ReviewState,
  run: Run,
  onOpenSession?: (sessionId: string) => void,
) {
  const { setNotice, load } = state;
  return (checkpoint: number, mode: RewindMode) =>
    run(async () => {
      const params = { session_id: sessionId, checkpoint, mode };
      // Rewinding files is the user's own call; rewinding only the conversation is not.
      const result = await (mode === "conversation"
        ? client!.call<SessionRewindResult>("session.rewind", params)
        : callGated<SessionRewindResult>(client!, "session.rewind", params));
      const parts: string[] = [];
      if (result.undo_checkpoint != null) {
        parts.push(
          `Files rewound (${result.restored.length} restored, ${result.removed.length} removed); checkpoint #${result.undo_checkpoint} undoes it.`,
        );
      }
      if (result.session_id) {
        parts.push("The conversation continues in a new session.");
        onOpenSession?.(result.session_id);
      }
      setNotice({ tone: "info", text: parts.join(" ") });
      await load();
    });
}

/** The checkpoint menu's entries: rewind files, and where a conversation was recorded, both or only it. */
export function useRewindItems(
  state: ReviewState,
  rewind: (checkpoint: number, mode: RewindMode) => Promise<void>,
  sessionId: string | null,
  client: DaemonClient | null,
) {
  const checkpoints = state.review?.checkpoints ?? [];
  const firstTurn = checkpoints.find((c) => c.kind === "turn")?.number ?? null;
  const items = useMemo(
    () =>
      checkpoints
        .slice()
        .reverse()
        .flatMap((checkpoint) => {
          const label = checkpointLabel(checkpoint, checkpoint.number === firstTurn);
          const entries = [
            {
              label: `Rewind files to ${label}`,
              icon: Undo2,
              onSelect: () => void rewind(checkpoint.number, "files"),
            },
          ];
          if (checkpoint.conversation) {
            entries.push({
              label: `Rewind files and conversation to ${label}`,
              icon: History,
              onSelect: () => void rewind(checkpoint.number, "both"),
            });
            entries.push({
              label: `Rewind only the conversation to ${label}`,
              icon: History,
              onSelect: () => void rewind(checkpoint.number, "conversation"),
            });
          }
          return entries;
        }),
    // `rewind` is a fresh closure each render; the list follows the checkpoints.
    [checkpoints, firstTurn, sessionId, client],
  );
  return { items, checkpoints, firstTurn };
}

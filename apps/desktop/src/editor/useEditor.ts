// The editing side of the file on screen: its buffer, whether it can be edited, and saving it
// through the app's relay (files/bridge.ts), with the confirmations a guarded file asks for.

import { useCallback, useEffect, useRef, useState } from "react";
import type { EditorState } from "@codemirror/state";
import type { FileNeeds, FilesBaselineResult, FileEncoding } from "@imperium/protocol";

import { attachedToken, NOT_CONNECTED } from "../daemon/userCall.ts";
import { FILE_FORBIDDEN, isConflict, writeFile, FILE_BUSY, type FilesWriteRefusal } from "../files/bridge.ts";
import { baseOf, bufferKey, dropBuffer, isDirty, syncBuffer, type Buffer } from "./buffers.ts";
import { changedBlock, mustAsk, readOnlyReason, TOO_LARGE_TO_SAVE, tooLargeToSave, writeParams, type DiffLine, type Disk } from "./save.ts";

export type Ask =
  | { needs: "secret" }
  | { needs: "harness"; diff: DiffLine[]; source: string; agentChanged: boolean };

export type Problem = { kind: "conflict" } | { kind: "error"; message: string };

export type EditorFile = { sessionId: string; root: number; path: string; text: string; disk: Disk; encoding: FileEncoding; cut: boolean; onServer: boolean };

export function useEditor(file: EditorFile, actions: { reread(): void; baseline(root: number, path: string): Promise<FilesBaselineResult> }) {
  const key = bufferKey(file.sessionId, file.root, file.path);
  const buffer = syncBuffer(key, file);
  const [, setRevision] = useState(0);
  const render = useCallback(() => setRevision((n) => n + 1), []);
  const [ask, setAsk] = useState<Ask | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  /** The app refused to relay a save: the file is read-only until it is opened again. */
  const [refused, setRefused] = useState<string | null>(null);
  const saving = useRef(false);
  const current = useRef(key);
  current.current = key;

  useEffect(() => {
    setAsk(null);
    setProblem(null);
    setRefused(null);
  }, [key]);

  const reason = refused ?? readOnlyReason(buffer.disk, { onServer: file.onServer, cut: file.cut });

  const send = async (target: Buffer, needs: FileNeeds | undefined, retried = false) => {
    const token = attachedToken();
    const base = target.base;
    if (saving.current || (!base && !target.gone)) return;
    if (token === null) return setProblem({ kind: "error", message: NOT_CONNECTED });
    const sent = target.text;
    const built = writeParams(file, sent, target.disk, base ?? { hash: "", file_id: "" }, target.encoding, needs);
    const params = target.gone ? { ...built, base: null, create: true } : built;
    if (tooLargeToSave(params.text)) return setProblem({ kind: "error", message: TOO_LARGE_TO_SAVE });
    saving.current = true;
    setProblem(null);
    try {
      const result = await writeFile(params, token);
      target.saved = sent;
      target.lastSaved = sent;
      target.saves = (target.saves ?? 0) + 1;
      target.gone = false;
      target.theirs = undefined;
      target.outside = undefined;
      target.base = { hash: result.hash, file_id: result.file_id };
      target.disk = { ...target.disk, hash: result.hash, fileId: result.file_id };
      actions.reread();
    } catch (failure) {
      if (current.current !== key) return;
      const refusal = failure as FilesWriteRefusal;
      if (isConflict(refusal)) {
        setProblem({ kind: "conflict" });
        // Read what the file holds now, for Merge and Compare.
        actions.reread();
      } else if (refusal.code === FILE_BUSY && !retried) {
        window.setTimeout(() => {
          if (current.current === key) void send(target, needs, true);
        }, 2000);
      } else if (refusal.code === FILE_BUSY) setProblem({ kind: "error", message: "The file is busy, so it was not saved. Try again." });
      else if (refusal.code === null) setRefused(refusal.message);
      else {
        // The file became guarded since it was read: ask on the next save.
        const wanted = refusal.code === FILE_FORBIDDEN ? (refusal.data as { needs?: FileNeeds } | null)?.needs : undefined;
        if (wanted) {
          target.disk = { ...target.disk, needs: wanted };
          target.confirmed.delete(wanted);
        }
        setProblem({ kind: "error", message: refusal.message ?? String(failure) });
      }
    } finally {
      saving.current = false;
      render();
    }
  };

  const save = async () => {
    if (reason !== null || saving.current) return;
    const needs = buffer.disk.needs;
    if (!mustAsk(needs, buffer.confirmed)) return send(buffer, needs);
    if (needs === "secret") return setAsk({ needs });
    // A file that configures the agent: show what the save would change since the earlier version.
    let earlier: FilesBaselineResult = { source: "none", agent_changed_this_session: false };
    try {
      earlier = await actions.baseline(file.root, file.path);
    } catch {
      setProblem({ kind: "error", message: "The earlier version of this file could not be read." });
    }
    if (current.current !== key) return;
    setAsk({ needs: "harness", diff: earlier.text === undefined ? [] : changedBlock(earlier.text, buffer.text), source: earlier.source, agentChanged: earlier.agent_changed_this_session });
  };

  return {
    text: buffer.text,
    state: buffer.state,
    dirty: isDirty(buffer),
    /** Whether a save would go through without asking or being refused. */
    auto: !buffer.theirs && reason === null && problem === null && ask === null && !mustAsk(buffer.disk.needs, buffer.confirmed),
    reason,
    ask,
    problem,
    save: () => void save(),
    confirm: () => {
      if (!ask) return;
      setAsk(null);
      buffer.confirmed.add(ask.needs);
      void send(buffer, ask.needs);
    },
    cancel: () => setAsk(null),
    change: (text: string) => {
      const dirty = isDirty(buffer);
      buffer.text = text;
      if (dirty !== isDirty(buffer) || isDirty(buffer)) render();
    },
    keep: (state: EditorState) => void (buffer.state = state),
    /** Drops the buffer and reads the file again. */
    theirs: buffer.theirs,
    outside: buffer.outside,
    gone: buffer.gone === true,
    hash: buffer.theirs?.disk.hash ?? buffer.disk.hash,
    saves: buffer.saves ?? 0,
    saved: buffer.saved,
    markGone: () => {
      if (buffer.gone) return;
      buffer.gone = true;
      render();
    },
    /** Takes the file's new text as the base, keeping `text` on screen. */
    rebase: (text: string) => {
      const theirs = buffer.theirs;
      if (!theirs) return;
      Object.assign(buffer, { text, saved: theirs.text, disk: theirs.disk, base: baseOf(theirs.disk), encoding: theirs.encoding, theirs: undefined, state: buffer.state });
      setProblem(null);
      render();
    },
    restore: () => {
      const mine = buffer.outside?.mine;
      if (mine === undefined) return;
      buffer.text = mine;
      buffer.outside = undefined;
      render();
      void send(buffer, buffer.disk.needs && buffer.confirmed.has(buffer.disk.needs) ? buffer.disk.needs : undefined);
    },
    dismiss: () => {
      buffer.outside = undefined;
      render();
    },
    reload: () => {
      dropBuffer(key);
      setProblem(null);
      actions.reread();
      render();
    },
  };
}

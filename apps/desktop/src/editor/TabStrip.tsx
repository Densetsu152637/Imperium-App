// The editor's tabs, New file, and the question asked before unsaved text is left (D16).

import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Notice } from "@imperium/ui";

import { Tooltip } from "../components/Tooltip.tsx";
import { visibleName } from "../files/content.ts";
import type { FilesModel } from "../files/useFiles.ts";
import { bufferKey, dirtyFiles, dropBuffer, getBuffer, isDirty } from "./buffers.ts";
import { createFile, saveBuffer } from "./headless.ts";
import { registerLeaveAsker } from "./leave.ts";
import { setSessionTabs, useEditorDoc } from "./tabStore.ts";
import { sameTab, withoutTab, withTab, type Tab } from "./tabs.ts";

type Question = { kind: "close"; tab: Tab } | { kind: "leave"; then: () => void };

const nameOf = (tab: Tab) => visibleName(tab.path.split("/").pop() ?? tab.path);

export function TabStrip({ model }: { model: FilesModel }) {
  const sessionId = model.sessionId ?? "";
  const tabs = useEditorDoc().sessions[sessionId] ?? [];
  const [question, setQuestion] = useState<Question | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [naming, setNaming] = useState<string | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const restored = useRef<string | null>(null);

  const dirty = (tab: Tab) => {
    const buffer = getBuffer(bufferKey(sessionId, tab.root, tab.path));
    return buffer !== undefined && isDirty(buffer);
  };
  const { open, target } = model;
  const isActive = (tab: Tab) => target !== null && sameTab(tab, target);

  // After a restart the last tab shows again; only its place was stored.
  useEffect(() => {
    if (!sessionId || restored.current === sessionId) return;
    restored.current = sessionId;
    const last = tabs[tabs.length - 1];
    if (!target && last) open(last.root, last.path, last.line, last.column);
  }, [sessionId, tabs, target, open]);

  // Every file shown gets a tab.
  const file = model.shown.kind === "file" ? model.file : null;
  const root = file?.root.index;
  const path = file?.path;
  useEffect(() => {
    if (!sessionId || root === undefined || path === undefined) return;
    if (tabs.some((tab) => tab.root === root && tab.path === path)) return;
    const next = withTab(tabs, { root, path }, dirty);
    if (next === null) return setProblem("Every tab has unsaved changes. Save or close one to keep this file in a tab.");
    for (const tab of tabs) if (!next.some((kept) => sameTab(kept, tab))) dropBuffer(bufferKey(sessionId, tab.root, tab.path));
    setSessionTabs(sessionId, next);
    // Only showing a file opens a tab: a closed one must not come back while its file is still up.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId, root, path, target?.key]);

  useEffect(() => registerLeaveAsker((then) => setQuestion({ kind: "leave", then })), []);

  const close = useCallback(
    (tab: Tab) => {
      const { tabs: rest, next } = withoutTab(tabs, tab);
      dropBuffer(bufferKey(sessionId, tab.root, tab.path));
      setSessionTabs(sessionId, rest);
      if (next && target && sameTab(tab, target)) open(next.root, next.path, next.line, next.column);
    },
    [tabs, sessionId, target, open],
  );

  const answer = async (save: boolean) => {
    const asked = question;
    if (!asked) return;
    setQuestion(null);
    setProblem(null);
    const files = asked.kind === "close" ? [{ sessionId, root: asked.tab.root, path: asked.tab.path }] : dirtyFiles();
    for (const place of files) {
      const buffer = getBuffer(bufferKey(place.sessionId, place.root, place.path));
      if (!buffer) continue;
      if (!save) {
        dropBuffer(bufferKey(place.sessionId, place.root, place.path));
        continue;
      }
      const failed = await saveBuffer(place, buffer);
      if (failed === null) continue;
      if (place.sessionId === sessionId) open(place.root, place.path);
      return setProblem(failed === "ask" ? "Save this file in the editor first: it needs a confirmation." : failed);
    }
    if (asked.kind === "close") close(asked.tab);
    else asked.then();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
    if (step === 0 || tabs.length === 0) return;
    event.preventDefault();
    const index = (tabs.findIndex(isActive) + step + tabs.length) % tabs.length;
    open(tabs[index].root, tabs[index].path);
    list.current?.querySelectorAll<HTMLElement>('[role="tab"]')[index]?.focus();
  };

  const create = async () => {
    const name = naming?.trim();
    if (!name) return;
    const into = target?.root ?? 0;
    const failed = await createFile({ sessionId, root: into, path: name });
    setProblem(failed);
    if (failed !== null) return;
    setNaming(null);
    open(into, name);
  };

  return (
    <div className="files-tabs">
      {tabs.length > 0 && (
        // The tab list holds tabs only (ARIA); each close button follows its tab by CSS order.
        <div className="files-tablist">
          <div ref={list} role="tablist" aria-label="Open files" onKeyDown={onKeyDown}>
            {tabs.map((tab, index) => (
              <Tooltip key={`${tab.root}:${tab.path}`} text={visibleName(tab.path)}>
                <button type="button" role="tab" style={{ order: 2 * index }} aria-selected={isActive(tab)} tabIndex={isActive(tab) ? 0 : -1} onClick={() => open(tab.root, tab.path)}>
                  {nameOf(tab)}
                  {dirty(tab) && <span aria-label="unsaved"> ●</span>}
                </button>
              </Tooltip>
            ))}
          </div>
          {tabs.map((tab, index) => (
            <button
              key={`${tab.root}:${tab.path}`}
              type="button"
              className="small"
              style={{ order: 2 * index + 1 }}
              aria-label={`Close ${nameOf(tab)}`}
              onClick={() => (dirty(tab) ? setQuestion({ kind: "close", tab }) : close(tab))}
            >
              ×
            </button>
          ))}
        </div>
      )}
      {!model.onServer &&
        (naming === null ? (
          <button type="button" className="small" onClick={() => setNaming("")}>
            New file
          </button>
        ) : (
          <form
            onSubmit={(event) => {
              event.preventDefault();
              void create();
            }}
          >
            <input aria-label="Path of the new file" autoFocus value={naming} spellCheck={false} onChange={(event) => setNaming(event.target.value)} />
            <button type="submit" className="small">
              Create
            </button>
            <button type="button" className="small" onClick={() => setNaming(null)}>
              Cancel
            </button>
          </form>
        ))}
      {question && (
        <div role="alertdialog" aria-label="Save changes?">
          <Notice
            tone="warn"
            title="Save changes?"
            action={
              <>
                <button type="button" onClick={() => void answer(true)}>
                  Save
                </button>
                <button type="button" className="danger" onClick={() => void answer(false)}>
                  Don't save
                </button>
                <button type="button" autoFocus onClick={() => setQuestion(null)}>
                  Cancel
                </button>
              </>
            }
          >
            {question.kind === "close" ? `${visibleName(question.tab.path)} has changes that are not saved.` : "Some files have changes that are not saved."}
          </Notice>
        </div>
      )}
      {problem && (
        <p role="alert" className="files-problem">
          {problem}
        </p>
      )}
    </div>
  );
}

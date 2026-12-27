// What the editor says above a file: why it is read-only, a failed save, and the questions asked
// before a guarded save. File text is only ever drawn as text nodes.

import { useState } from "react";
import { Notice } from "@imperium/ui";
import { merge3, type Conflict } from "./merge3.ts";
import { changedBlock } from "./save.ts";
import type { useEditor } from "./useEditor.ts";

const SOURCES: Record<string, string> = { checkpoint: "the last checkpoint", head: "the last commit" };

export function EditorNotices({ editor, byAgent }: { editor: ReturnType<typeof useEditor>; byAgent: boolean }) {
  const { ask, problem, reason, dirty } = editor;
  const [compare, setCompare] = useState<Conflict[] | null>(null);
  const [overwrite, setOverwrite] = useState(false);
  const theirs = editor.theirs;
  const merge = () => {
    if (!theirs) return;
    const merged = merge3(editor.saved, editor.text, theirs.text);
    if (merged.ok) editor.rebase(merged.text);
    else setCompare(merged.conflicts);
  };
  return (
    <>
      {theirs && (
        <Notice
          tone="danger"
          title="Changed on disk"
          action={
            overwrite ? (
              <>
                <button
                  onClick={() => {
                    setOverwrite(false);
                    editor.rebase(editor.text);
                    editor.save();
                  }}
                >
                  Overwrite
                </button>
                <button onClick={() => setOverwrite(false)}>Cancel</button>
              </>
            ) : (
              <>
                <button onClick={merge}>Merge</button>
                <button onClick={() => setCompare(compare ? null : [])}>Compare</button>
                <button onClick={() => editor.rebase(theirs.text)}>Use file</button>
                <button onClick={() => setOverwrite(true)}>Keep mine</button>
              </>
            )
          }
        >
          {overwrite ? "Keep your text? Saving it then replaces what the file holds now." : "The file changed under your unsaved text, which is untouched."}
          {compare && (
            <>
              {compare.map((conflict) => (
                <p key={`${conflict.start}-${conflict.end}`}>
                  Both changed line {conflict.start + 1}
                  {conflict.end > conflict.start + 1 ? ` to ${conflict.end}` : ""}.
                </p>
              ))}
              <pre className="files-diff" tabIndex={0} aria-label="The file compared with your text">
                {changedBlock(theirs.text, editor.text)
                  .map((line) => `${line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "} ${line.text}`)
                  .join("\n")}
              </pre>
            </>
          )}
        </Notice>
      )}
      {editor.outside && (
        <Notice
          tone="info"
          title={byAgent ? "The agent changed this file" : "Changed on disk"}
          action={
            <>
              {editor.outside.mine !== undefined && <button onClick={editor.restore}>Restore my save</button>}
              <button onClick={editor.dismiss}>Dismiss</button>
            </>
          }
        >
          The editor shows the new text. Undo brings the old text back.
        </Notice>
      )}
      {editor.gone && <Notice tone="warn">This file was deleted. Your text is still here; Save creates it again.</Notice>}
      {reason && <Notice tone="info" title="Read-only">{reason}</Notice>}
      {reason && dirty && <Notice tone="warn">Your unsaved text is still here.</Notice>}
      {problem?.kind === "conflict" && !theirs && (
        <Notice tone="danger" title="Changed on disk" action={<button onClick={editor.reload}>Reload</button>}>
          The file changed since you opened it, so it was not saved. Reload replaces your text with the file.
        </Notice>
      )}
      {problem?.kind === "error" && <Notice tone="danger" title="Not saved">{problem.message}</Notice>}
      {ask && (
        <Notice
          tone="warn"
          title={ask.needs === "secret" ? "This file holds secrets" : "This file configures the agent"}
          action={
            <>
              <button onClick={editor.confirm}>Save anyway</button>
              <button onClick={editor.cancel}>Cancel</button>
            </>
          }
        >
          {ask.needs === "secret" ? (
            "Save it? You are asked once while it stays open."
          ) : (
            <>
              {ask.agentChanged && <p>The agent changed this file in this session.</p>}
              <p>{SOURCES[ask.source] ? `Changes since ${SOURCES[ask.source]}:` : "There is no earlier version to compare with."}</p>
              {ask.diff.length > 0 && (
                <pre className="files-diff" tabIndex={0} aria-label="Changes to this file">
                  {ask.diff.map((line, index) => `${line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "} ${line.text}`).join("\n")}
                </pre>
              )}
            </>
          )}
        </Notice>
      )}
    </>
  );
}

// What the editor says above a file: why it is read-only, a failed save, and the questions asked
// before a guarded save. File text is only ever drawn as text nodes.

import { Notice } from "@imperium/ui";
import type { useEditor } from "./useEditor.ts";

const SOURCES: Record<string, string> = { checkpoint: "the last checkpoint", head: "the last commit" };

export function EditorNotices({ editor }: { editor: ReturnType<typeof useEditor> }) {
  const { ask, problem, reason, dirty } = editor;
  return (
    <>
      {reason && <Notice tone="info" title="Read-only">{reason}</Notice>}
      {reason && dirty && <Notice tone="warn">Your unsaved text is still here.</Notice>}
      {problem?.kind === "conflict" && (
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

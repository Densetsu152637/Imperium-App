// One tool call as a quiet, collapsed row: state, tool, what it does, and how long it took.
// Opening it shows the arguments and the result; long text folds behind "show more".

import { useState } from "react";

import { type ToolEntry, clipText, formatToolDuration, prettyArguments } from "@imperium/client";
import { ToolState } from "./ToolState.tsx";

export function ToolCall({ entry, open: opened = false }: { entry: ToolEntry; /** Open from the start (the Verbose level). */ open?: boolean }) {
  // The body renders only while open, so a long transcript keeps one summary line per call. A click
  // decides for this row; until then it follows `opened`, so a change of level reaches it.
  const [chosen, setChosen] = useState<boolean | null>(null);
  const open = chosen ?? opened;
  const args = prettyArguments(entry.arguments);
  const row = (
    <>
      <span className="tool-state">
        <ToolState ok={entry.ok} />
      </span>
      {entry.tool && <span className="tool-name">{entry.tool}</span>}
      <span className="tool-summary">{entry.summary}</span>
      {/* The cross above already says "failed" to a screen reader; the chip is for the eye. */}
      {entry.ok === false && (
        <span className="tool-failure" aria-hidden="true">
          Failed
        </span>
      )}
      {entry.durationMs !== null && <span className="tool-duration">{formatToolDuration(entry.durationMs)}</span>}
    </>
  );
  const failed = entry.ok === false ? " failed" : "";
  if (!args && !entry.output) {
    return <div className={`tool plain${failed}`}>{row}</div>;
  }
  return (
    <details
      className={`tool${failed}`}
      open={open}
      // The toggle also fires when `opened` itself changes, which is no choice of the reader's.
      onToggle={(event) => setChosen(event.currentTarget.open === opened ? null : event.currentTarget.open)}
    >
      <summary>{row}</summary>
      {open && (
        <div className="tool-body">
          {args && <ToolText label="Arguments" text={args} />}
          {entry.output && <ToolText label="Result" text={entry.output} />}
        </div>
      )}
    </details>
  );
}

function ToolText({ label, text }: { label: string; text: string }) {
  const [whole, setWhole] = useState(false);
  const clipped = whole ? null : clipText(text);
  return (
    <div className="tool-text">
      <div className="tool-label">{label}</div>
      <pre>{clipped ?? text}</pre>
      {clipped !== null && (
        <button type="button" className="link tool-more" onClick={() => setWhole(true)}>
          Show more
        </button>
      )}
    </div>
  );
}

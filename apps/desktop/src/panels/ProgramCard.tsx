// One `run_script` call as a card: the program, the calls it makes (rows that appear as they start),
// what it printed, and the closing summary of its calls. It is open while the program runs and
// closed after; a click on its row overrides either. The calls are the ordinary tool rows.

import { useState } from "react";

import { type ToolEntry, clipText } from "@imperium/client";
import { ToolCall, ToolState } from "@imperium/ui";

import { programCardView, toggledOpen } from "../sessions/programCard.ts";

export function ProgramCard({ program, calls, open: opened = false }: { program: ToolEntry; calls: ToolEntry[]; /** Card and calls open from the start (the Verbose level). */ open?: boolean }) {
  // `null` follows the program (open while it runs); a click on the row decides from then on.
  const [chosen, setChosen] = useState<boolean | null>(null);
  const view = programCardView(program, calls);
  const byDefault = opened || view.openWhileRunning;
  const open = chosen ?? byDefault;
  const failed = calls.filter((call) => call.ok === false).length;
  return (
    <details
      className={`tool program${program.ok === false ? " failed" : ""}`}
      open={open}
    >
      {/* Only a click on the row (Enter and Space click it too) records a choice; the browser's own
          toggle, including the one when the card mounts open, does not. */}
      <summary
        onClick={(event) => {
          event.preventDefault();
          setChosen(toggledOpen(chosen, byDefault));
        }}
      >
        <span className="tool-state">
          <ToolState ok={program.ok} />
        </span>
        <span className="tool-name">{program.tool}</span>
        <span className="tool-summary">{view.heading}</span>
        {program.ok === false && (
          <span className="tool-failure" aria-hidden="true">
            Failed
          </span>
        )}
        {failed > 0 && <span className="tool-failure">{failed} failed</span>}
      </summary>
      {open && (
        <div className="tool-body">
          {view.code && <ProgramText label="Program" text={view.code} />}
          {calls.length > 0 && (
            <div className="tool-text">
              <div className="tool-label">Calls</div>
              <div className="tool-group-calls">
                {calls.map((call) => (
                  <ToolCall key={call.callId} entry={call} open={opened} />
                ))}
              </div>
            </div>
          )}
          {view.printed && <ProgramText label="Output" text={view.printed} />}
          {view.summary && <div className="muted program-summary">{view.summary}</div>}
        </div>
      )}
    </details>
  );
}

function ProgramText({ label, text }: { label: string; text: string }) {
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

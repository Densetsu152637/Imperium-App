// The lines that fold work away: consecutive tool calls ("Read 3 files, ran 2 commands"), and one
// turn's work at the Summary level. Each is a button that opens what it holds, with a spinner and the
// current step while anything runs and the number of failed calls.

import { useState, type ReactNode } from "react";

import { type ToolEntry, type WorkSummary, describeToolRun, describeWork, toolRunState } from "@imperium/client";
import { ToolCall } from "./ToolCall.tsx";
import { ToolState } from "./ToolState.tsx";

export function ToolGroup({ calls }: { calls: ToolEntry[] }) {
  const { ok, current } = toolRunState(calls);
  return (
    <Line ok={ok} text={describeToolRun(calls)} failed={calls.filter((call) => call.ok === false).length} current={current && (current.summary || current.tool)}>
      {() => calls.map((call, index) => <ToolCall key={index} entry={call} />)}
    </Line>
  );
}

/** One turn's work: how long, how many calls and what changed; while it runs, the newest text. */
export function WorkLine({ work, children }: { work: WorkSummary; children: () => ReactNode }) {
  return (
    <Line ok={work.running ? null : work.failed === 0} text={(work.running && work.newest) || describeWork(work)} failed={work.failed}>
      {children}
    </Line>
  );
}

function Line({ ok, text, failed, current, children }: { ok: boolean | null; text: string; failed: number; current?: string | null; children: () => ReactNode }) {
  // What the line holds renders only while open, so a long run of calls stays one line.
  const [open, setOpen] = useState(false);
  return (
    <div className="tool tool-group">
      <button type="button" className="tool-line" aria-expanded={open} onClick={() => setOpen((was) => !was)}>
        <span className="tool-chevron" aria-hidden="true">
          ›
        </span>
        <span className="tool-state">
          <ToolState ok={ok} />
        </span>
        <span className="tool-summary">{text}</span>
        {failed > 0 && <span className="tool-failure">{failed} failed</span>}
        {current && <span className="tool-current">{current}</span>}
      </button>
      {open && <div className="tool-group-calls">{children()}</div>}
    </div>
  );
}

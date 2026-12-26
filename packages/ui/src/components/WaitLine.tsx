// The status line under a sent message (and in the Agents panel's rows) while the core works
// before the agent's first output: what it waits on (waits.ts), how long it has waited, and
// the action that ends or answers the wait.

import { LoaderCircle, Play, Square } from "lucide-react";
import { useEffect, useState } from "react";

import { formatWaitElapsed as formatElapsed, type WaitView } from "@imperium/client";

import { Tooltip } from "./Tooltip.tsx";

/** The current time, every second while `active`. */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return now;
}

export type WaitHandlers = {
  /** Stops the session's work (`session.control` `stop`). */
  onStop?: () => void;
  /** Resumes a stopped session. */
  onResume?: () => void;
  /** Ends a usage-limit or quiet-machine wait now. */
  onResumeNow?: () => void;
  /** Answers a budget question for the pending message. */
  onBudget?: (confirm: boolean) => void;
  budgetDisabledReason?: string;
};

export type WaitLineProps = {
  view: WaitView;
  compact?: boolean;
  /** The label of the stop shortcut ("Ctrl+."), for the Stop button's tooltip. */
  stopShortcut: string;
  /** Display names by model id, for the model's tooltip; none when omitted. */
  modelAliases?: ReadonlyMap<string, string>;
} & WaitHandlers;

/** The model a wait is about, for its tooltip: "Qwen 3 (4B) (llamacpp:Qwen3-4B…)" when it has an alias. */
function modelLabel(model: string, aliases: ReadonlyMap<string, string> | undefined): string {
  const alias = aliases?.get(model);
  return alias ? `${alias} (${model})` : model;
}

export function WaitLine({ view, compact = false, stopShortcut, modelAliases, ...handlers }: WaitLineProps) {
  const now = useNow(true);
  const stopKeys = stopShortcut;
  const elapsed = formatElapsed(now - view.since);
  const text = <span className="wait-text">{view.text}</span>;
  return (
    <div className={`wait-line${compact ? " compact" : ""}`} role="status">
      <LoaderCircle className="wait-spinner" aria-hidden="true" />
      {view.model ? (
        // The model the wait is about: a tooltip on the text, which the keyboard can reach.
        <Tooltip text={`Model: ${modelLabel(view.model, modelAliases)}`} tapToShow>
          <span className="wait-text" tabIndex={0}>
            {view.text}
          </span>
        </Tooltip>
      ) : (
        text
      )}
      <span className="wait-elapsed muted" aria-label={`waiting for ${elapsed}`}>
        {elapsed}
      </span>
      {view.action === "stop" && handlers.onStop && (
        <Tooltip text={`Pause the agent and its subagents at their next safe point (${stopKeys})`}>
          <button type="button" className="ghost danger small" onClick={handlers.onStop}>
            <Square aria-hidden="true" /> Stop
          </button>
        </Tooltip>
      )}
      {view.action === "resume" && handlers.onResume && (
        <button type="button" className="ghost small" onClick={handlers.onResume}>
          <Play aria-hidden="true" /> Resume
        </button>
      )}
      {view.action === "resume_now" && handlers.onResumeNow && (
        <button type="button" className="ghost small" onClick={handlers.onResumeNow}>
          Resume now
        </button>
      )}
      {view.action === "budget" && handlers.onBudget && (
        <>
          <button
            type="button"
            className="primary small"
            disabled={!!handlers.budgetDisabledReason}
            onClick={() => handlers.onBudget?.(true)}
          >
            Send anyway
          </button>
          <button type="button" className="ghost small" onClick={() => handlers.onBudget?.(false)}>
            Don&apos;t send
          </button>
        </>
      )}
    </div>
  );
}

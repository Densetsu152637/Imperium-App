// What the Local models page says about a llama.cpp model's tuning, under its name: whether it is
// tuned, when and by how much, a running search, and the button that tunes it (again).

import type { TunedModel, TuneRun } from "@imperium/protocol";
import { Tooltip } from "@imperium/ui";

import { tunedText, tuningText } from "./overview.ts";

export function TuneState({
  name,
  tuned,
  run,
  inUse,
  disabled,
  onTune,
  onCancel,
  onServer = false,
}: {
  name: string;
  tuned: TunedModel | undefined;
  /** The model's newest tuning run, if any. */
  run: TuneRun | undefined;
  /** Whether loads use tuned profiles (`models.local.tuned_profiles`). */
  inUse: boolean;
  disabled: boolean;
  onTune: () => void;
  onCancel: (runId: string) => void;
  /** The window is connected to a server, which refuses tuning to every connection. */
  onServer?: boolean;
}) {
  const running = run?.state === "running";
  return (
    <span className="model-tune">
      <span className="muted" role={running ? "status" : undefined}>
        {running ? tuningText(run) : tunedText(tuned, inUse)}
        {run?.state === "failed" && run.message ? ` · Tuning failed: ${run.message}` : ""}
      </span>
      {onServer ? (
        <span className="muted">Tuning is not available on a server.</span>
      ) : running ? (
        <button className="ghost small" aria-label={`Cancel tuning ${name}`} onClick={() => onCancel(run.run_id)}>
          Cancel
        </button>
      ) : (
        <Tooltip text="Find the fastest settings that fit in memory. It loads the model many times.">
          <button className="ghost small" disabled={disabled} aria-label={`${tuned ? "Re-tune" : "Tune"} ${name}`} onClick={onTune}>
            {tuned ? "Re-tune" : "Tune"}
          </button>
        </Tooltip>
      )}
    </span>
  );
}

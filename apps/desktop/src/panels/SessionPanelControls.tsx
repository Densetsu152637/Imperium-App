import { FolderPlus, Gauge, GitCompare, SlidersHorizontal, X } from "lucide-react";
import type { BudgetStatus } from "@imperium/protocol";
import { pickFolder } from "../daemon/connection";
import { projectName } from "../environments/projectIcons";
import { describeUsage, formatShare, indicator, modelSpec } from "../models/budgets";
import { Badge, Tooltip } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { Switch } from "../components/Switch";
import { ROOT, TRANSCRIPT_VIEWS, breakdownUsed, describeUse, formatCost, formatCount, formatTokens, totals, transcriptViewLabel, type Entry, type SessionState } from "@imperium/client";
import { useId } from "react";
import { useSettings } from "../settings/settings";
import { sessionViews, useChosenView } from "../sessions/transcriptLevel";
import { reasoningAvailable } from "../sessions/effort";
import { sessionModeOf } from "../sessions/sessionMode";
import { CompareForm } from "./ComparePanel";
import { ContextBreakdownView } from "./ContextBreakdown";
import { EffortSelect, SessionModeSelect, PermissionModeSelect, SessionModelSelect } from "./ModelSelect";
import { activeProfile } from "../sessions/profiles";
import { ResumeControls, describePolicy } from "./ResumeControls";
import type { SessionPanelProps } from "./SessionPanel";

export type SessionDrawerName = "context" | "options" | "compare";

type SessionDrawerProps = Pick<SessionPanelProps, "session" | "models" | "localModels" | "onCompare" | "onSetResumePolicy"> & {
  drawer: SessionDrawerName; drawerId: string; rendered: boolean;
  setRendered: (value: boolean) => void; close: () => void; sum: ReturnType<typeof totals>;
};
export function SessionDrawer({ session, models, localModels, onCompare, onSetResumePolicy,
  drawer, drawerId, rendered, setRendered, close, sum }: SessionDrawerProps) {
  const outputs = session.entries.filter((entry): entry is Extract<Entry, { kind: "tool" }> => entry.kind === "tool");
  return (
    <section
      id={drawerId}
      className="session-drawer"
      aria-label={drawer === "context" ? "Context and outputs" : drawer === "compare" ? "Compare models" : "Session options"}
    >
      <IconButton icon={X} label="Close" size="sm" className="session-drawer-close" onClick={close} />
      {drawer === "compare" ? (
        onCompare && (
          <CompareForm
            models={models}
            localModels={localModels}
            onStart={onCompare}
            onClose={close}
          />
        )
      ) : drawer === "context" ? (
        <div className="session-sections">
          <section className="context-window-section">
            <h3>Context window</h3>
            <ContextBreakdownView session={session} />
          </section>
          <section>
            <h3>Session totals</h3>
            <dl>
              <dt>Prompt tokens</dt>
              <dd>{formatCount(sum.prompt)}</dd>
              <dt>Cached</dt>
              <dd>{formatCount(sum.cached)}</dd>
              <dt>Completion</dt>
              <dd>{formatCount(sum.completion)}</dd>
              <dt>Model calls</dt>
              <dd>{session.calls.length}</dd>
              <dt>Cost</dt>
              <dd>{formatCost(sum.costUsd)}</dd>
            </dl>
          </section>
          <section>
            <h3>Outputs</h3>
            {outputs.length === 0 ? (
              <p className="muted">No tool output yet.</p>
            ) : (
              <ul className="outputs">
                {outputs.slice(-8).map((tool, index) => (
                  <li key={index} className={tool.ok === false ? "failed" : undefined}>
                    {tool.output ? (
                      <Tooltip text={tool.output} tapToShow>
                        <span tabIndex={0}>{tool.summary}</span>
                      </Tooltip>
                    ) : tool.summary}
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      ) : (
        <div className="session-sections session-options">
          <section>
            <h3>Display</h3>
            <label className="option-row">
              <Switch checked={rendered} onChange={setRendered} label="Render Markdown" />
              Render Markdown
            </label>
            <SessionOutputChoice sessionId={session.summary.session_id} />
            <p className="muted">
              <Tooltip text={session.summary.project_dir} tapToShow>
                <span tabIndex={0}>{projectName(session.summary.project_dir)} · {session.summary.isolation}</span>
              </Tooltip>
            </p>
          </section>
          <section>
            <h3>Usage limits</h3>
            <ResumeControls
              key={session.summary.session_id}
              policy={session.summary.resume_policy}
              onSave={onSetResumePolicy}
            />
          </section>
        </div>
      )}
    </section>
  );
}

/** How much of the work this session shows; "As in Settings" follows Settings → General → Chat. */
function SessionOutputChoice({ sessionId }: { sessionId: string }) {
  const fromSettings = useSettings().transcriptView;
  const chosen = useChosenView(sessionId);
  const name = useId();
  const options = [{ value: null, label: "As in Settings", description: `Now ${transcriptViewLabel(fromSettings)}.` }, ...TRANSCRIPT_VIEWS];
  return (
    <fieldset className="session-output">
      <legend>Session output</legend>
      {options.map(({ value, label, description }) => (
        <label key={label}>
          <input type="radio" name={name} checked={chosen === value} onChange={() => sessionViews.set(sessionId, value)} />
          <span>
            {label} <span className="muted">{description}</span>
          </span>
        </label>
      ))}
    </fieldset>
  );
}

type SessionFooterProps = Pick<SessionPanelProps, "session" | "models" | "localModels" | "localRuntime" | "onOpenLocalModels" | "onSetModel" | "onSetSessionMode" | "onSetEffort" | "onSetPermissionMode" | "onCompare" | "onCommand" | "budgets" | "client"> & {
  archived: boolean; drawer: SessionDrawerName | null; drawerId: string;
  toggle: (next: SessionDrawerName) => void; sum: ReturnType<typeof totals>;
};
export function SessionFooter({ session, models, localModels, localRuntime = null, onOpenLocalModels, onSetModel,
  onSetSessionMode, onSetEffort, onSetPermissionMode, onCompare, onCommand, budgets = [], client, archived, drawer, drawerId,
  toggle, sum }: SessionFooterProps) {
  // The Ratio profile pinned by the daemon when the session was created.
  const profileName = activeProfile(session.summary.harness);
  return (
    <footer className="session-footer" aria-label="Session status">
      <SessionModelSelect
        key={session.summary.session_id}
        current={session.summary.model}
        busy={session.busy}
        disabled={archived}
        models={models}
        local={localModels}
        runtime={localRuntime}
        onOpenLocalModels={onOpenLocalModels}
        onSwitch={onSetModel}
      />
      {profileName && (
        <Badge className="session-profile" title="The Ratio profile this session runs, chosen when it was started. A new session can run another.">
          {`${profileName} profile`}
        </Badge>
      )}
      {onSetSessionMode && (
        <SessionModeSelect
          key={`session-mode-${session.summary.session_id}`}
          current={sessionModeOf(session.summary)}
          busy={session.busy}
          disabled={archived}
          onServer={client?.daemon?.server === true}
          onChange={onSetSessionMode}
        />
      )}
      {onSetEffort && (
        <EffortSelect
          key={`effort-${session.summary.session_id}`}
          current={session.summary.effort}
          sent={session.summary.effort_sent}
          reasons={reasoningAvailable(session.summary)}
          hasModel={session.summary.model !== null}
          disabled={archived}
          onChange={onSetEffort}
        />
      )}
      {onSetPermissionMode && (
        <PermissionModeSelect
          key={`mode-${session.summary.session_id}`}
          current={session.summary.permission_mode}
          disabled={archived}
          client={client}
          onChange={onSetPermissionMode}
        />
      )}
      {onCommand && client?.daemon?.server !== true && (
        <IconButton
          icon={FolderPlus}
          label="Add folder to this session"
          disabled={archived}
          onClick={() => void pickFolder("Add folder to this session").then((folder) => (folder ? onCommand("add_dir", folder) : null))}
        />
      )}
      {session.summary.capped && (
        <Badge
          tone="warn"
          title="Every call that is not a read asks, whatever the mode or the rules say, and an approval covers one call only. A session started from review comments written by other people stays capped for good: start a new session, or branch, to work uncapped. A session woken by review comments is capped until the wake ends."
        >
          capped (review wake)
        </Badge>
      )}
      <span className="session-footer-spacer" />
      {sum.costUsd !== null && (
        <Tooltip text="Session cost" tapToShow>
          <span className="session-cost muted" tabIndex={0}>{formatCost(sum.costUsd)}</span>
        </Tooltip>
      )}
      {onCompare && !archived && (
        <IconButton
          icon={GitCompare}
          label="Compare models"
          tooltip="Compare models: send one message to a copy of this conversation on several models"
          size="sm"
          className="footer-button"
          onClick={() => toggle("compare")}
          aria-expanded={drawer === "compare"}
          aria-controls={drawer === "compare" ? drawerId : undefined}
          disabled={session.busy}
        />
      )}
      <IconButton
        icon={SlidersHorizontal}
        label="Session options"
        tooltip={`Session options: Markdown and usage limits (when usage runs out: ${describePolicy(session.summary.resume_policy)})`}
        size="sm"
        className="footer-button"
        onClick={() => toggle("options")}
        aria-expanded={drawer === "options"}
        aria-controls={drawer === "options" ? drawerId : undefined}
      />
      <SessionFooterMeters {...{ session, models, budgets, drawer, drawerId, toggle, sum }} />
    </footer>
  );
}

type MeterProps = Pick<SessionFooterProps, "session" | "models" | "budgets" | "drawer" | "drawerId" | "toggle" | "sum">;

function SessionFooterMeters({ session, models, budgets = [], drawer, drawerId, toggle, sum }: MeterProps) {
  return (
    <>
      <BudgetMark
        budgets={budgets}
        environmentId={session.summary.environment_id ?? null}
        spec={modelSpec(session.summary.model, models)}
      />
      <ContextMeter
        session={session}
        promptTokens={sum.prompt}
        open={drawer === "context"}
        controls={drawer === "context" ? drawerId : undefined}
        onToggle={() => toggle("context")}
      />
    </>
  );
}

/**
 * How full the root agent's context was on its latest call, as a small bar and `12.3k / 32.8k`;
 * pressing it opens the full breakdown.
 */
function ContextMeter({
  session,
  promptTokens,
  open,
  controls,
  onToggle,
}: {
  session: SessionState;
  promptTokens: number;
  open: boolean;
  controls?: string;
  onToggle: () => void;
}) {
  const breakdown = session.breakdowns[ROOT];
  const used = breakdown ? breakdownUsed(breakdown) : 0;
  const limit = breakdown?.contextWindow ?? null;
  const share = limit ? Math.min(used / limit, 1) : null;
  const text = breakdown
    ? limit
      ? `${formatTokens(used)} / ${formatTokens(limit)}`
      : `${formatTokens(used)} tokens`
    : promptTokens > 0
      ? `${formatTokens(promptTokens)} prompt tokens`
      : "Context";
  const level = share === null ? "" : share >= 0.9 ? " full" : share >= 0.7 ? " high" : "";
  const detail = breakdown
    ? `Context: ${describeUse(breakdown)}${share !== null ? ` (${Math.round(share * 100)}%)` : ""}. Show the breakdown, totals, and outputs.`
    : "Show the context breakdown, totals, and outputs";
  return (
    <Tooltip text={detail}>
      <button
        type="button"
        className={`ghost context-meter${level}`}
        onClick={onToggle}
        aria-expanded={open}
        aria-controls={controls}
      >
        {share !== null && (
          <span className="context-meter-bar" aria-hidden="true">
            <span style={{ width: `${Math.max(share * 100, 2)}%` }} />
          </span>
        )}
        <span className="context-meter-text">{text}</span>
      </button>
    </Tooltip>
  );
}

/**
 * A small mark when a budget over the session has passed an alert threshold: amber near the
 * limit, red when used up. Its tooltip lists each such budget.
 */
function BudgetMark({
  budgets,
  environmentId,
  spec,
}: {
  budgets: BudgetStatus[];
  environmentId: string | null;
  spec: string | null;
}) {
  const shown = indicator(budgets, environmentId, spec);
  if (!shown) return null;
  const lines = shown.all.map(
    (status) =>
      `${status.label}: ${formatShare(status.share)} (${describeUsage(status, formatTokens)}), resets ${status.window_end}` +
      (status.exceeded && status.budget.action !== "warn"
        ? status.budget.action === "ask"
          ? "; new turns ask first"
          : "; new turns are blocked"
        : ""),
  );
  return (
    <Tooltip text={lines.join("\n")} tapToShow>
      <span className={`budget-mark ${shown.level}`} role="status" tabIndex={0}>
        <Gauge aria-hidden="true" />
        <span>{formatShare(shown.status.share)}</span>
        <span className="visually-hidden">of {shown.status.label}</span>
      </span>
    </Tooltip>
  );
}

// Create or change a stored task: what a run may do comes first, with its plain-words summary.

import { useState } from "react";
import type { EnvironmentInfo, ScheduleTask, ScheduleTaskFields } from "@imperium/protocol";
import { Field, Notice } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import { draftOf, formGrant, grantLines, permissionWords, savable, savedFields, PERMISSIONS, type Draft, type TriggerDraft } from "./model";

export function ScheduleForm({
  task,
  environments,
  error,
  busy,
  onSave,
  onClose,
}: {
  task?: ScheduleTask;
  environments: EnvironmentInfo[];
  error: string | null;
  busy: boolean;
  onSave: (fields: ScheduleTaskFields) => void;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState(() => draftOf(task, environments[0]?.id ?? ""));
  const set = (change: Partial<Draft>) => setDraft((old) => ({ ...old, ...change }));
  const setTrigger = (index: number, change: Partial<TriggerDraft>) =>
    set({ triggers: draft.triggers.map((trigger, at) => (at === index ? { ...trigger, ...change } : trigger)) });
  const environmentName = environments.find((env) => env.id === draft.environment)?.name;
  const check = (label: string, checked: boolean, change: (on: boolean) => void) => (
    <label>
      <input type="checkbox" checked={checked} onChange={(event) => change(event.target.checked)} /> {label}
    </label>
  );
  const text = (label: string, value: string, change: (value: string) => void, hint?: string) => (
    <Field label={label} hint={hint}>
      <input value={value} onChange={(event) => change(event.target.value)} />
    </Field>
  );
  const area = (label: string, value: string, change: (value: string) => void, hint?: string) => (
    <Field label={label} hint={hint}>
      <textarea rows={3} value={value} onChange={(event) => change(event.target.value)} />
    </Field>
  );
  const select = <Value extends string>(label: string, value: Value, options: readonly (readonly [Value, string])[], change: (value: Value) => void) => (
    <Field label={label}>
      <select value={value} onChange={(event) => change(event.target.value as Value)}>
        {options.map(([option, words]) => (
          <option key={option} value={option}>
            {words}
          </option>
        ))}
      </select>
    </Field>
  );
  // The agent works with its own settings: the daemon refuses a task that sets them.
  const own = !task?.to_agent;
  const title = task ? "Edit schedule" : "New schedule";
  return (
    <Dialog
      label={title}
      title={title}
      onClose={onClose}
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
      footer={
        <>
          <button type="button" className="ghost" onClick={onClose}>
            Cancel
          </button>
          <button type="button" className="primary" disabled={busy || !savable(draft, task)} onClick={() => onSave(savedFields(draft, task))}>
            {task ? "Save" : "Create"}
          </button>
        </>
      }
    >
      <fieldset>
        <legend>What a run may do</legend>
        {own && select("Permission", draft.permission, PERMISSIONS.map((permission) => [permission, permission] as const), (permission) => set({ permission }))}
        {own && <p>{permissionWords(draft.permission)}</p>}
        {own && area("Allowed tools", draft.allow, (allow) => set({ allow }), "One rule a line. These run without asking.")}
        {select("Environment", draft.environment, environments.map((env) => [env.id, env.name] as const), (environment) => set({ environment }))}
        {own && area("Folders", draft.folders, (folders) => set({ folders }), "One folder a line, inside the environment's. Empty: its first folder.")}
        {own && text("Time budget in seconds", draft.seconds, (seconds) => set({ seconds }))}
        {own && text("Token budget", draft.tokens, (tokens) => set({ tokens }), "Empty: no limit.")}
        {own && text("Cost budget in USD", draft.cost, (cost) => set({ cost }), "Empty: no limit.")}
        <section aria-label="Effective grant">
          <ul>
            {grantLines(formGrant(draft, task), environmentName).map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </section>
      </fieldset>
      {text("Name", draft.name, (name) => set({ name }))}
      {task?.workflow ? (
        <p>Runs the workflow {task.workflow.name}.</p>
      ) : (
        area("Prompt", draft.prompt, (prompt) => set({ prompt }), "What the run is told.")
      )}
      {check("Enabled", draft.enabled, (enabled) => set({ enabled }))}
      <fieldset>
        <legend>Triggers</legend>
        {draft.triggers.map((trigger, index) => (
          <div key={index}>
            {select(
              `Trigger ${index + 1}`,
              trigger.kind,
              [["every", "Every interval"], ["cron", "Cron"], ["at", "Once at"], ["on_daemon_start", "On daemon start"]],
              (kind) => setTrigger(index, { kind, value: "" }),
            )}
            {trigger.kind !== "on_daemon_start" && text(`Trigger ${index + 1} value`, trigger.value, (value) => setTrigger(index, { value }))}
            {trigger.kind === "cron" && text(`Trigger ${index + 1} time zone`, trigger.tz, (tz) => setTrigger(index, { tz }))}
            {draft.triggers.length > 1 && (
              <button type="button" className="ghost small" onClick={() => set({ triggers: draft.triggers.filter((_, at) => at !== index) })}>
                Remove trigger {index + 1}
              </button>
            )}
          </div>
        ))}
        <button type="button" className="ghost small" onClick={() => set({ triggers: [...draft.triggers, { kind: "every", value: "", tz: "" }] })}>
          Add trigger
        </button>
        {text("Jitter", draft.jitter, (jitter) => set({ jitter }), "Such as 5m.")}
      </fieldset>
      {own && text("Profile", draft.profile, (profile) => set({ profile }), "Empty: the usual one.")}
      {own && text("Model", draft.model, (model) => set({ model }), "endpoint:model. Empty: the usual one.")}
      {own && select("Mode", draft.mode, [["", "Default"], ["chat", "Chat"], ["code", "Code"]], (mode) => set({ mode }))}
      {own && check("A git worktree for each run", draft.worktree, (worktree) => set({ worktree }))}
      {own && draft.worktree && text("Worktree branch name", draft.worktreeName, (worktreeName) => set({ worktreeName }), "{run} stands for the run number.")}
      {select("Missed runs", draft.missed, [["skip", "Skip"], ["run_once_on_wake", "Run once on wake"], ["run_all", "Run all"]], (missed) => set({ missed }))}
      {draft.missed === "run_all" && text("Most runs to catch up", draft.catchupMax, (catchupMax) => set({ catchupMax }))}
      {select("Overlap", draft.overlap, [["skip", "Skip"], ["allow", "Allow"]], (overlap) => set({ overlap }))}
      {check("Notify this computer", draft.notifyOs, (notifyOs) => set({ notifyOs }))}
      {check("Only when a run does not complete", draft.notifyFailureOnly, (notifyFailureOnly) => set({ notifyFailureOnly }))}
      {check("Wait for a quiet machine", draft.preferQuiet, (preferQuiet) => set({ preferQuiet }))}
      {draft.preferQuiet && text("Longest wait", draft.maxDefer, (maxDefer) => set({ maxDefer }), "Such as 2h.")}
    </Dialog>
  );
}

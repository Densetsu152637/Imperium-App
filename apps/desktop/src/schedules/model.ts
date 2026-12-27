// The Schedules panel's logic, apart from its markup: what state the panel is in, how a task and
// its grant are worded, and the form <-> protocol fields. Every value here is shown as plain text.

import type {
  ScheduleRow,
  ScheduleRunRecord,
  ScheduleTask,
  ScheduleTaskFields,
  ScheduleTrigger,
  SchedulePermission,
} from "@imperium/protocol";

/** What the panel shows: the listing's state comes before its contents. */
export type PanelState = "loading" | "error" | "empty" | "list";

export const panelState = (rows: ScheduleRow[] | null, error: string | null): PanelState =>
  rows === null ? (error ? "error" : "loading") : rows.length === 0 ? "empty" : "list";

export const rowName = (row: ScheduleRow): string => row.name ?? row.id;

export const isConfig = (row: ScheduleRow): boolean => row.origin === "config";

export const awaitsApproval = (row: ScheduleRow): boolean => row.approved === false && !!row.hash;

/** The reason a row cannot run, without the hash an unapproved one carries for older clients. */
export const problemText = (row: ScheduleRow): string | null => row.problem?.replace(/ \(hash [^)]*\)/, "") ?? null;

export const runsOf = (runs: ScheduleRunRecord[], id: string): ScheduleRunRecord[] => runs.filter((run) => run.schedule_id === id);

/** The runs waiting for the user. A run recorded `needs_you` that has ended waits for nothing. */
export const needingYou = (runs: ScheduleRunRecord[]): ScheduleRunRecord[] =>
  runs.filter((run) => run.status === "needs_you" && !run.ended_at);

/** The runs `schedules.stop` can end. */
export const stoppable = (runs: ScheduleRunRecord[]): ScheduleRunRecord[] =>
  runs.filter((run) => !run.ended_at && ["deferred", "started", "needs_you"].includes(run.status));

export function statusText(row: ScheduleRow, runs: ScheduleRunRecord[], paused: boolean): string {
  if (needingYou(runsOf(runs, row.id)).length > 0) return "Needs you";
  if (awaitsApproval(row)) return "Waiting for your approval";
  if (row.running) return row.deferred ? `Waiting: ${row.deferred}` : "Running";
  const problem = problemText(row);
  if (problem) return `Cannot run: ${problem}`;
  if (!row.enabled) return "Disabled";
  return paused ? "Paused" : "Ready";
}

export function lastResult(row: ScheduleRow): string {
  if (!row.last_run) return "Never run";
  return `${row.last_ok ? "Last run completed" : "Last run did not complete"} (${row.last_run})`;
}

const PERMISSION_WORDS: Record<SchedulePermission, string> = {
  auto: "Runs without asking when the rules and the classifier allow a call. Any other call pauses the run until you answer. It runs no commands.",
  default: "Asks you before anything your task's allowed tools do not cover, and waits for your answer.",
  accept_edits: "Edits files without asking; other calls your allowed tools do not cover wait for your answer.",
  plan: "Reads and plans only.",
  dont_ask: "Never asks: a call your allowed tools do not cover is refused and the run goes on.",
};

export const PERMISSIONS = Object.keys(PERMISSION_WORDS) as SchedulePermission[];

export const permissionWords = (permission: SchedulePermission): string => PERMISSION_WORDS[permission];

/** A task, or the fields a form holds, as far as they say what a run may do. */
export type Grant = Pick<ScheduleTaskFields, "permission" | "allow" | "folders" | "budget" | "environment" | "worktree" | "workflow" | "to_agent">;

/** The effective grant in plain words, one sentence a line. */
export function grantLines(grant: Grant, environmentName?: string): string[] {
  if (grant.to_agent) {
    return [`No new session: agent ${grant.to_agent} receives the prompt and works in its own mode and permissions.`];
  }
  const permission = grant.permission ?? "auto";
  const allow = grant.allow ?? [];
  const folders = grant.folders ?? [];
  const budget = grant.budget;
  const limits = [
    `${budget?.seconds ?? 3600} seconds`,
    budget?.tokens != null ? `${budget.tokens} tokens` : null,
    budget?.cost_usd != null ? `${budget.cost_usd} USD` : null,
  ].filter(Boolean);
  return [
    `Permission ${permission}: ${permissionWords(permission)}`,
    allow.length ? `Without asking it may use: ${allow.join(", ")}.` : "No tool is allowed without asking.",
    `Folders: ${folders.length ? folders.join(", ") : "the environment's first folder"}${
      environmentName || grant.environment ? ` in ${environmentName ?? grant.environment}` : ""
    }${grant.worktree?.enabled ? ", in a git worktree for each run" : ""}.`,
    `Each run stops at ${limits.join(" or ")}.`,
    ...(grant.workflow?.hosted_strong ? ["Its workflow may call a hosted model: data leaves this computer, and calls may cost money."] : []),
  ];
}

export function triggerText(trigger: ScheduleTrigger): string {
  switch (trigger.kind) {
    case "cron":
      return `cron ${trigger.expression}${trigger.tz ? ` (${trigger.tz})` : ""}`;
    case "every":
      return `every ${trigger.interval}`;
    case "at":
      return `at ${trigger.time}`;
    default:
      return "on daemon start";
  }
}

/** Every field of a task that an approval covers, as label and text, the grant first. */
export function taskFields(task: ScheduleTask): [string, string][] {
  const optional = (value: string | undefined) => value || "default";
  return [
    ["Permission", task.permission],
    ["Allowed tools", task.allow.join("\n") || "none"],
    ["Folders", task.folders.join("\n") || "none"],
    ["Budget", `${task.budget.seconds ?? 3600} s; tokens ${task.budget.tokens ?? "no limit"}; cost ${task.budget.cost_usd ?? "no limit"}`],
    ["Name", task.name],
    ["Prompt", task.prompt],
    ["Environment", task.environment],
    ["Triggers", task.triggers.map(triggerText).join("\n")],
    ["Jitter", task.jitter || "none"],
    ["Profile", optional(task.profile)],
    ["Model", optional(task.model)],
    ["Mode", optional(task.mode)],
    ["Worktree", task.worktree.enabled ? (task.worktree.name ?? "yes") : "no"],
    ["Missed runs", `${task.missed}, at most ${task.catchup_max}`],
    ["Overlap", task.overlap],
    ["Notify", task.notify.join(", ") || "none"],
    ["Quiet machine", task.prefer_quiet ? `preferred, at most ${task.max_defer || "the default"}` : "not waited for"],
    ["Workflow", task.workflow?.name ?? "none"],
    ...(task.workflow
      ? ([
          ["Workflow arguments", task.workflow.args === undefined ? "none" : JSON.stringify(task.workflow.args, null, 2)],
          ["Most agents", `${task.workflow.max_agents ?? "default"}`],
          ["Hosted strong model", task.workflow.hosted_strong ? "yes" : "no"],
          ["Package hash", task.workflow.package_hash ?? "none"],
        ] as [string, string][])
      : []),
    ["Delivered to agent", task.to_agent || "none"],
  ];
}

export type TriggerDraft = { kind: ScheduleTrigger["kind"]; value: string; tz: string };

export type Draft = {
  name: string;
  prompt: string;
  enabled: boolean;
  triggers: TriggerDraft[];
  jitter: string;
  environment: string;
  folders: string;
  profile: string;
  model: string;
  mode: "" | "chat" | "code";
  permission: SchedulePermission;
  allow: string;
  worktree: boolean;
  worktreeName: string;
  seconds: string;
  tokens: string;
  cost: string;
  missed: "skip" | "run_once_on_wake" | "run_all";
  catchupMax: string;
  overlap: "skip" | "allow";
  notifyOs: boolean;
  notifyFailureOnly: boolean;
  preferQuiet: boolean;
  maxDefer: string;
};

const draftTrigger = (trigger: ScheduleTrigger): TriggerDraft => ({
  kind: trigger.kind,
  value: trigger.kind === "cron" ? trigger.expression : trigger.kind === "every" ? trigger.interval : trigger.kind === "at" ? trigger.time : "",
  tz: trigger.kind === "cron" ? (trigger.tz ?? "") : "",
});

/** The form of a new task (permission `auto`), or of `task`. */
export function draftOf(task?: ScheduleTask, environment = ""): Draft {
  return {
    name: task?.name ?? "",
    prompt: task?.prompt ?? "",
    enabled: task?.enabled ?? true,
    triggers: task ? task.triggers.map(draftTrigger) : [{ kind: "every", value: "1d", tz: "" }],
    jitter: task?.jitter ?? "",
    environment: task?.environment ?? environment,
    folders: task?.folders.join("\n") ?? "",
    profile: task?.profile ?? "",
    model: task?.model ?? "",
    mode: task?.mode ?? "",
    permission: task?.permission ?? "auto",
    allow: task?.allow.join("\n") ?? "",
    worktree: task?.worktree.enabled ?? false,
    worktreeName: task?.worktree.name ?? "",
    seconds: String(task?.budget.seconds ?? 3600),
    tokens: task?.budget.tokens != null ? String(task.budget.tokens) : "",
    cost: task?.budget.cost_usd != null ? String(task.budget.cost_usd) : "",
    missed: task?.missed ?? "run_once_on_wake",
    catchupMax: String(task?.catchup_max ?? 3),
    overlap: task?.overlap ?? "skip",
    notifyOs: task?.notify.includes("os") ?? false,
    notifyFailureOnly: task?.notify.includes("failure_only") ?? false,
    preferQuiet: task?.prefer_quiet ?? false,
    maxDefer: task?.max_defer ?? "",
  };
}

const lines = (text: string): string[] => text.split("\n").map((line) => line.trim()).filter(Boolean);

const number = (text: string): number | undefined => {
  const value = Number(text.trim());
  return text.trim() && Number.isFinite(value) ? value : undefined;
};

/** The fields to send. An empty optional text clears it; the daemon checks everything. */
export function fieldsOf(draft: Draft): ScheduleTaskFields {
  const seconds = number(draft.seconds);
  const tokens = number(draft.tokens);
  const cost = number(draft.cost);
  const catchup = number(draft.catchupMax);
  const folders = lines(draft.folders);
  return {
    name: draft.name,
    prompt: draft.prompt,
    enabled: draft.enabled,
    triggers: draft.triggers.map(({ kind, value, tz }): ScheduleTrigger =>
      kind === "cron"
        ? { kind, expression: value.trim(), ...(tz.trim() ? { tz: tz.trim() } : {}) }
        : kind === "every"
          ? { kind, interval: value.trim() }
          : kind === "at"
            ? { kind, time: value.trim() }
            : { kind },
    ),
    jitter: draft.jitter.trim(),
    environment: draft.environment,
    // Sent even when empty: an omitted field would keep the folders already stored.
    folders,
    profile: draft.profile.trim(),
    model: draft.model.trim(),
    ...(draft.mode ? { mode: draft.mode } : { clear_mode: true }),
    permission: draft.permission,
    allow: lines(draft.allow),
    worktree: { enabled: draft.worktree, ...(draft.worktreeName.trim() ? { name: draft.worktreeName.trim() } : {}) },
    budget: {
      ...(seconds !== undefined ? { seconds } : {}),
      ...(tokens !== undefined ? { tokens } : {}),
      ...(cost !== undefined ? { cost_usd: cost } : {}),
    },
    missed: draft.missed,
    ...(catchup !== undefined ? { catchup_max: catchup } : {}),
    overlap: draft.overlap,
    notify: [...(draft.notifyOs ? (["os"] as const) : []), ...(draft.notifyFailureOnly ? (["failure_only"] as const) : [])],
    prefer_quiet: draft.preferQuiet,
    max_defer: draft.maxDefer.trim(),
  };
}

/** What a form is editing besides its own fields: what the task runs, which the form keeps. */
type Kept = Pick<ScheduleTask, "workflow" | "to_agent">;

/** What Save sends. A workflow task has no prompt, and sending one would replace its workflow. */
export function savedFields(draft: Draft, task?: Kept): ScheduleTaskFields {
  const fields = fieldsOf(draft);
  if (task?.workflow) delete fields.prompt;
  return fields;
}

/** What the form's grant is said of: its fields, and what the task runs. */
export const formGrant = (draft: Draft, task?: Kept): Grant => ({ ...fieldsOf(draft), workflow: task?.workflow, to_agent: task?.to_agent });

/** Whether the form holds enough to be saved. */
export const savable = (draft: Draft, task?: Kept): boolean =>
  Boolean(draft.name.trim() && draft.environment && (task?.workflow || draft.prompt.trim()));

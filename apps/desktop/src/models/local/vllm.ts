// What the vLLM card of the Local models page shows and calls (VllmCard.tsx). Setup and removal
// are the user's own calls (daemon/userCall.ts) and each asks first: the daemon answers the first
// call with what would happen, and only the confirmation sends `approved: true`.

import type {
  RuntimeVllmJob,
  RuntimeVllmManaged,
  RuntimeVllmPlan,
  RuntimeVllmRemoveResult,
  RuntimeVllmResult,
  RuntimeVllmSetupResult,
} from "@imperium/protocol";

export type VllmMode = RuntimeVllmPlan["mode"];
export type VllmCall = <T>(method: string, params: unknown) => Promise<T>;

export const MODE_LABELS: Record<VllmMode, string> = {
  venv: "in its own Python environment",
  docker: "in Docker",
  wsl: "inside WSL2",
};

/** Whether the daemon does not have the method at all (an older imperium-core). */
export const lacksVllm = (error: unknown): boolean => (error as { code?: unknown } | null)?.code === -32601;

export type VllmView =
  | { kind: "unusable"; reasons: string[] }
  | { kind: "offer"; modes: VllmMode[] }
  | { kind: "running"; step: string; line: string | null }
  | { kind: "failed"; step: string; error: string | null; lines: string | null; modes: VllmMode[] }
  | { kind: "installed"; managed: RuntimeVllmManaged };

/** What the card shows for `status`. */
export function vllmView(status: RuntimeVllmResult): VllmView {
  const job: RuntimeVllmJob | undefined = status.job;
  const modes = status.modes.filter((mode) => mode.allowed).map((mode) => mode.mode);
  if (job?.state === "running") return { kind: "running", step: job.step, line: job.line ?? null };
  if (status.managed) return { kind: "installed", managed: status.managed };
  if (job?.state === "failed") return { kind: "failed", step: job.step, error: job.error ?? null, lines: job.line ?? null, modes };
  if (modes.length > 0) return { kind: "offer", modes };
  const reasons = status.modes.flatMap((mode) => (mode.reason ? [mode.reason] : []));
  return { kind: "unusable", reasons: [...new Set(reasons)] };
}

/** `status` with the job a `runtime.vllm_progress` notification carries. */
export const withJob = (status: RuntimeVllmResult, job: RuntimeVllmJob): RuntimeVllmResult => ({ ...status, job });

/** Setting up: `ask` fetches the plan to show; only `confirm` starts it, and only that plan. */
export function setupFlow(user: VllmCall) {
  let shown: RuntimeVllmPlan | null = null;
  return {
    async ask(mode: VllmMode): Promise<RuntimeVllmPlan> {
      shown = null;
      shown = (await user<RuntimeVllmSetupResult>("runtime.vllm_setup", { mode, approved: false })).plan;
      return shown;
    },
    cancel(): void {
      shown = null;
    },
    async confirm(): Promise<void> {
      const plan = shown;
      shown = null;
      if (plan) await user<RuntimeVllmSetupResult>("runtime.vllm_setup", { mode: plan.mode, approved: true, plan_hash: plan.hash });
    },
  };
}

/** Removing: `ask` answers what would be deleted; only `confirm` deletes it. */
export function removalFlow(user: VllmCall) {
  let asked = false;
  return {
    async ask(): Promise<string> {
      const answer = await user<RuntimeVllmRemoveResult>("runtime.vllm_remove", { approved: false });
      asked = true;
      return answer.would_remove;
    },
    cancel(): void {
      asked = false;
    },
    async confirm(): Promise<string | null> {
      if (!asked) return null;
      asked = false;
      return (await user<RuntimeVllmRemoveResult>("runtime.vllm_remove", { approved: true })).would_remove;
    },
  };
}

#!/usr/bin/env node
// PreToolUse (Bash|PowerShell, and Monitor for the plan check alone): best-effort git guard. Denies force pushes, hook bypasses and history
// rewrites of pushed commits for everyone, subagent pushes other than their own feature branch (and the git config,
// -c, remote and low-level push forms that could retarget one), and git commit/push by root before intake (see
// intake-gate.mjs). Ask-level rules (remote ref deletion, publish, tag-push and infrastructure
// apply) deny subagents and never prompt root, so an unattended session does not halt. Fails CLOSED for a command it
// received: an analysis error, or a command past the guard's limits (nesting, unwrap steps, size), is denied with a
// reason instead of being allowed unanalysed. Input that is not a Bash or PowerShell command is not its business.
import { noteBuildFolder } from './lib/build-note.mjs';
import { isMain, isSubagent, planDecision, preToolDecision, runHook, str } from './lib/hook-io.mjs';
import { evaluateGitCommand } from './lib/git-rules.mjs';
import { denyBody, intakeState, logFailOpen, unknownReason } from './lib/intake-state.mjs';

/** Rules whose refusal reminds the caller that the whole call was refused, not only the named command. */
const WHOLE_CALL_RULES = new Set(['leaf-push', 'leaf-pr', 'analysis-limit']);
const NOTHING_RAN = ' Nothing in this call ran, its other commands included.';

/** Reason shown when the analysis itself failed. */
const ANALYSIS_ERROR = 'git-guard could not analyse this command safely';

/**
 * PreToolUse handler: the decision for a Bash or PowerShell command, or null to leave it to the host.
 * Any exception while analysing the command (including stack overflow) denies the command.
 * @param {object} input hook input
 * @param {object} [env] environment
 * @param {object} [overrides] test seams: `evaluate` replaces the analyser; the rest is merged into its context
 */
export function handle(input, env = process.env, overrides = {}) {
  if (input.hook_event_name && input.hook_event_name !== 'PreToolUse') return null;
  const tool = str(input.tool_name);
  if (tool !== 'Bash' && tool !== 'PowerShell') return null;
  const command = input.tool_input?.command;
  if (typeof command !== 'string' || !command.trim()) return null;
  try {
    return decide(input, env, overrides, tool, command);
  } catch (e) {
    return preToolDecision('deny', `DOCTRINE-DENY:analysis-error: ${ANALYSIS_ERROR} (${String(e?.name ?? 'Error')}: ${String(e?.message ?? e).slice(0, 120)}). It is denied rather than allowed unanalysed; split it into simple commands.`);
  }
}

function decide(input, env, overrides, tool, command) {
  const { evaluate = evaluateGitCommand, ...contextOverrides } = overrides;
  let intakeMessage;
  if (!isSubagent(input)) {
    const state = intakeState(input.session_id, env);
    if (state === 'missing') intakeMessage = denyBody(env);
    else if (state === 'unknown' && /git/i.test(command)) logFailOpen('git-guard', input, unknownReason(input.session_id, env), env);
  }
  const finding = evaluate(command, {
    intakeMessage,
    shell: tool === 'PowerShell' ? 'powershell' : 'bash',
    isLeaf: isSubagent(input),
    cwd: str(input.cwd) || process.cwd(),
    ...contextOverrides,
  });
  if (!finding) return null;
  if (finding.level === 'deny' || isSubagent(input)) return preToolDecision('deny', `DOCTRINE-DENY:${finding.rule}: ${finding.message}${WHOLE_CALL_RULES.has(finding.rule) ? NOTHING_RAN : ''}`);
  // Ask-level rules (delete-ref, publish, infra-apply) deny subagents but never prompt root: a
  // prompt halts an unattended session, so root's own authorization rules govern these commands.
  return null;
}

/** Run from a plugin launcher or directly, with an explicit host taking precedence. */
export async function runGitGuard(host, loadPlan = () => import('./plan-guard.mjs')) {
  // Only the Claude hosts reach this handler; the others have their own adapters and no plan check.
  const guard = async (input, env) => {
    const decision = handle(input, env) ?? await planDecision(input, env, loadPlan);
    if (!decision) await noteBuildFolder(input, env);
    return decision;
  };
  await runHook('git-guard', guard, process.env, host);
}

if (isMain(import.meta.url)) await runGitGuard(process.argv[2] === '--host' ? process.argv[3] : undefined);

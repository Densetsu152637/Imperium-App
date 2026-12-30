#!/usr/bin/env node
import { isMain, preToolDecision, runHook } from './lib/hook-io.mjs';
import { handle as writerCap, writerProfile } from './writer-cap.mjs';
import { evaluatePolicy, policyCall } from '../pursue/policy.mjs';
import { toResult, tryCatch } from '../pursue/result.mjs';

const enabled = (env) => env.DOCTRINE_PURSUE_POLICY === '1';
const deny = (id, reason) => preToolDecision('deny', 'DOCTRINE-DENY:' + id + ': ' + reason);

/** The single PreToolUse entry for policy and the existing writer reservation. */
export async function handle(input, env = process.env, now = Date.now(), reserve = writerCap) {
  if (!enabled(env)) return reserve(input, env, now);
  const checked = tryCatch(() => {
    const call = policyCall(input, (profile) => writerProfile(profile) === 'implementer');
    if (!call.ok) return { id: 'D-OWN-012', reason: call.error };
    return call.value ? evaluatePolicy(call.value, env, now) : null;
  });
  if (!checked.ok) return deny('D-OWN-012', 'Policy hook failed. Check the Pursue state directory and retry.');
  const result = checked.value;
  if (result?.id) return deny(result.id, result.reason);

  const reserved = await toResult(Promise.resolve().then(() => reserve(input, env, now)));
  if (!reserved.ok) return deny('D-OWN-002', 'Check implementers_per_repo and the writer registry and retry.');
  const decision = reserved.value?.hookSpecificOutput;
  if (decision?.permissionDecision === 'deny') {
    const reason = 'implementers_per_repo and writer registry. ' + decision.permissionDecisionReason;
    return deny('D-OWN-002', result?.warning ? reason + ' ' + result.warning : reason);
  }
  return result?.warning
    ? { hookSpecificOutput: { hookEventName: 'PreToolUse', additionalContext: result.warning } }
    : null;
}

const note = (result, text) => ({
  ...result,
  hookSpecificOutput: {
    hookEventName: 'PreToolUse', ...result?.hookSpecificOutput,
    additionalContext: [result?.hookSpecificOutput?.additionalContext, text].filter(Boolean).join(' '),
  },
});

/**
 * The model check, then `next`. The check comes first so that a refused writer dispatch reserves no writer slot, and a
 * check that fails (even to load) lets the dispatch through with one warning.
 */
export async function guarded(input, env, next, load = () => import('./model-reason.mjs')) {
  const checked = await toResult(Promise.resolve().then(async () => (await load()).check(input, env)));
  if (checked.ok && checked.value?.deny) return preToolDecision('deny', checked.value.deny);
  const result = input.tool_name === 'Workflow' ? null : await next(input, env);
  if (result?.hookSpecificOutput?.permissionDecision === 'deny') return result;
  if (checked.ok) return checked.value?.note ? note(result, checked.value.note) : result;
  const warning = 'model-reason: the model check failed, so this dispatch was not checked.';
  return note({ ...result, systemMessage: warning }, warning);
}

if (isMain(import.meta.url)) {
  if (enabled(process.env)) {
    await runHook('pursue-policy', (input, env) => guarded(input, env, handle), process.env, 'claude', { requireInput: true });
  } else await runHook('writer-cap', (input, env) => guarded(input, env, writerCap));
}

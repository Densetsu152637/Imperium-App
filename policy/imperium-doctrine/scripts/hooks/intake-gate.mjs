#!/usr/bin/env node
// Root intake gate. Two modes (--mode post | --mode pre):
//   post  PostToolUse Read|Grep: when root reads workflows/root-delegation.md, write the per-session marker
//         ${CLAUDE_PLUGIN_DATA}/state/<session>/intake-done.
//   pre   PreToolUse Edit|Write|NotebookEdit: root without the marker is denied (DOCTRINE-DENY:intake:).
// Subagents are never gated by intake; in mode pre implementers get the protected paths (lib/protected-paths.mjs) and
// all subagents the plan check (plan-guard.mjs). Unparseable input, a missing session id or a missing plugin data dir fail open
// (allow) and are logged to hook-errors.jsonl when a data dir exists.
import {
  isMain, isSubagent, planDecision, parseInput, preToolDecision, readStdin, str, trace,
} from './lib/hook-io.mjs';
import {
  denyMessage, intakeState, isDelegationFile, logFailOpen, markIntake, unknownReason,
} from './lib/intake-state.mjs';
import { protectedDenial } from './lib/protected-paths.mjs';
import { isDocumentation, readOwnerOverrides, ROOT_EDIT_REASON } from './lib/owner-overrides.mjs';

const PRE_TOOLS = new Set(['Edit', 'Write', 'NotebookEdit']);

/** The file path a Read or Grep call targets. */
function readTarget(input) {
  const ti = input.tool_input ?? {};
  return str(input.tool_name) === 'Grep' ? str(ti.path) : str(ti.file_path);
}

/** Gate for root intake. mode "post" (PostToolUse Read|Grep): mark intake done when root-delegation.md is read. mode "pre" (PreToolUse Edit|Write|NotebookEdit): deny until intake is done. Returns a PreToolUse decision object or null (allow); subagents (but see protected paths) and unknown state allow. */
export function handle(input, env = process.env, mode = 'pre') {
  if (isSubagent(input)) return mode === 'pre' ? protectedDenial(input) : null;
  const tool = str(input.tool_name);
  if (mode === 'post') {
    if (tool !== 'Read' && tool !== 'Grep') return null;
    if (!isDelegationFile(readTarget(input))) return null;
    if (!str(input.session_id).trim()) return logFailOpen('intake-gate', input, 'missing session_id', env);
    try {
      if (!markIntake(input.session_id, env)) logFailOpen('intake-gate', input, 'missing CLAUDE_PLUGIN_DATA', env);
    } catch (e) {
      logFailOpen('intake-gate', input, `marker write failed: ${String(e?.message ?? e)}`, env);
    }
    return null;
  }
  if (!PRE_TOOLS.has(tool)) return null;
  const target = str(input.tool_input?.file_path ?? input.tool_input?.notebook_path);
  if (readOwnerOverrides(env).root_edits_code === false && !isDocumentation(target)) {
    return preToolDecision('deny', ROOT_EDIT_REASON);
  }
  const state = intakeState(input.session_id, env);
  if (state === 'unknown') {
    logFailOpen('intake-gate', input, unknownReason(input.session_id, env), env);
    return null;
  }
  return state === 'missing' ? preToolDecision('deny', denyMessage(env)) : null;
}

function modeArg(argv = process.argv) {
  const i = argv.indexOf('--mode');
  return i >= 0 && argv[i + 1] === 'post' ? 'post' : 'pre';
}

async function main() {
  process.exitCode = 0;
  const mode = modeArg();
  let input = null;
  try {
    input = parseInput(await readStdin());
    if (!input) {
      logFailOpen('intake-gate', null, 'unparseable input');
      return;
    }
    const out = handle(input, process.env, mode)
      ?? (mode === 'pre' ? await planDecision(input, process.env, () => import('./plan-guard.mjs')) : null);
    trace('intake-gate', input, { mode, out: out ? 'deny' : 'none' });
    if (out) process.stdout.write(JSON.stringify(out) + '\n');
  } catch (error) {
    logFailOpen('intake-gate', input, `error: ${String(error?.message ?? error)}`);
    if (mode === 'pre' && PRE_TOOLS.has(str(input?.tool_name)) && !isSubagent(input)) {
      process.stdout.write(JSON.stringify(preToolDecision('deny', 'DOCTRINE-DENY:owner-overrides: Cannot read owner overrides.')) + '\n');
    }
  }
  process.exitCode = 0;
}

if (isMain(import.meta.url)) await main();

import { isSubagent, preToolDecision, runHook, str } from './lib/hook-io.mjs';
import { isDocumentation, readOwnerOverrides, ROOT_EDIT_REASON } from './lib/owner-overrides.mjs';
import { protectedDenial } from './lib/protected-paths.mjs';

export function handle(input, env = process.env) {
  if (input.hook_event_name !== 'PreToolUse' || input.tool_name !== 'apply_patch') return null;
  if (isSubagent(input)) return protectedDenial(input);
  try {
    if (readOwnerOverrides(env).root_edits_code !== false) return null;
    const targets = [...str(input.tool_input?.command).matchAll(/^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+)$/gm)];
    const denied = !targets.length || targets.some(([, target]) => !isDocumentation(target.trim()));
    return denied ? preToolDecision('deny', ROOT_EDIT_REASON) : null;
  } catch {
    return preToolDecision('deny', 'DOCTRINE-DENY:owner-overrides: Cannot read owner overrides.');
  }
}

export const runOwnerEditGate = () => runHook('owner-edit-gate', handle);

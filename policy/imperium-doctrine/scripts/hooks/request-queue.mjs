#!/usr/bin/env node
// Request queue hook, root only. Stop: refuses to end the turn while an owner request has no state, at most twice.
// On Claude Code the prompt side runs inside prompt-reminder.mjs and the start side inside session-start.mjs, so no
// event gains a second process. Codex runs all three events through runRequestQueue. Fails open.
import { isMain, isSubagent, runHook, str } from './lib/hook-io.mjs';
import { statusAnswer } from '../ledger/overview.mjs';
import { onPrompt, onStop, startText } from '../ledger/queue/intake.mjs';

const context = (hookEventName, additionalContext) => ({ hookSpecificOutput: { hookEventName, additionalContext } });

/** Hook output for one root event, or null. */
export function handle(input, env = process.env, host = 'claude') {
  if (isSubagent(input)) return null;
  const event = str(input.hook_event_name);
  if (event === 'Stop') return onStop(input, env, { host });
  if (event === 'UserPromptSubmit') {
    const { line, warning } = onPrompt(input, env, { host });
    const text = [warning, line, statusAnswer(input, env, undefined, host)].filter(Boolean).join('\n');
    if (!text) return null;
    return { ...(warning ? { systemMessage: warning } : {}), ...context(event, text) };
  }
  if (event === 'SessionStart') {
    const text = startText(input, env, { host });
    return text ? context(event, text) : null;
  }
  return null;
}

/** Run from a packaged launcher, which names its host. */
export async function runRequestQueue(host = 'claude') {
  const env = host === 'claude' ? process.env : { ...process.env, DOCTRINE_HOST: host };
  await runHook('request-queue', (input) => handle(input, env, host), env, host);
}

if (isMain(import.meta.url)) await runRequestQueue();

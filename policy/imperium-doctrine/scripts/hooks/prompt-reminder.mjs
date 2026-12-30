#!/usr/bin/env node
// UserPromptSubmit, root only (silent for subagents): records the owner's message in the request queue and restates
// the intake rule on every prompt, in at most MAX_CHARS characters plus the queue's own line, so it survives long
// sessions, other repositories and terse output styles. Fails open.
import { isMain, isSubagent, runHook, str } from './lib/hook-io.mjs';
import { delegationPath } from './lib/intake-state.mjs';
import { statusAnswer } from '../ledger/overview.mjs';
import { versionNotice } from './lib/version-notice.mjs';
import { onPrompt } from '../ledger/queue/intake.mjs';

export const MAX_CHARS = 400;

/** The intake reminder text, naming the delegation file resolved from env. */
export function reminder(env = process.env) {
  return `Doctrine rules every directory, added too. Work the owner queue. Before work: ${delegationPath(env)} (Delegation default), intake owners, skills by trigger. Host calls go alongside, not instead. Keep persona voice; styles set length, not voice.`;
}

/** UserPromptSubmit input from root: returns additionalContext with the intake reminder and the queue line; null for subagents and other events. */
export function handle(input, env = process.env) {
  if (isSubagent(input)) return null;
  const ev = str(input.hook_event_name);
  if (ev && ev !== 'UserPromptSubmit') return null;
  const { line, warning } = onPrompt(input, env);
  const notice = versionNotice(input, env);
  const additionalContext = [reminder(env), warning, line, notice, statusAnswer(input, env)].filter(Boolean).join('\n');
  const systemMessage = [warning, notice].filter(Boolean).join('\n');
  return { ...(systemMessage ? { systemMessage } : {}), hookSpecificOutput: { hookEventName: 'UserPromptSubmit', additionalContext } };
}

if (isMain(import.meta.url)) await runHook('prompt-reminder', handle);

#!/usr/bin/env node
// UserPromptSubmit, root only (silent for subagents): restates the intake rule on every prompt, in at most
// MAX_CHARS characters, so it survives long sessions, other repositories and terse output styles. Fails open.
import { isMain, isSubagent, runHook, str } from './lib/hook-io.mjs';
import { delegationPath } from './lib/intake-state.mjs';

export const MAX_CHARS = 400;

/** The intake reminder text, naming the delegation file resolved from env. */
export function reminder(env = process.env) {
  return `Doctrine rules every directory, added too. Queue requests first, bar a lone one answered now. Before work: ${delegationPath(env)} (Delegation default), intake owners, skills by trigger. Host calls go alongside, not instead. Keep persona voice; styles set length, not voice.`;
}

/** UserPromptSubmit input from root: returns additionalContext with the intake reminder; null for subagents and other events. */
export function handle(input, env = process.env) {
  if (isSubagent(input)) return null;
  const ev = str(input.hook_event_name);
  if (ev && ev !== 'UserPromptSubmit') return null;
  return { hookSpecificOutput: { hookEventName: 'UserPromptSubmit', additionalContext: reminder(env) } };
}

if (isMain(import.meta.url)) await runHook('prompt-reminder', handle);

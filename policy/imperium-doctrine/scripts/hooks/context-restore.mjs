#!/usr/bin/env node
import { evidencePointer } from '../context/pointers.mjs';
import { adoptContext } from './lib/context-adopt.mjs';
import { isMain, runHook } from './lib/hook-io.mjs';

const MAX_WIRE_BYTES = 2048;

/** Return model-visible lookup context for a Codex compaction continuation, or null. */
export function handleContextRestore(input, env = process.env, host = 'codex') {
  if (host !== 'codex' || input?.hook_event_name !== 'SessionStart' || input.source !== 'compact') return null;
  const agent = input.agent_id;
  if (agent === undefined && input.agent_type != null) return null;
  if (agent !== undefined && (typeof agent !== 'string' || !agent.trim())) return null;

  adoptContext(input, env, host);
  const additionalContext = evidencePointer(input, env, host);
  if (!additionalContext) return null;
  const output = { hookSpecificOutput: { hookEventName: 'SessionStart', additionalContext } };
  return Buffer.byteLength(JSON.stringify(output) + '\n') <= MAX_WIRE_BYTES ? output : null;
}

/** Read the hook payload and emit an optional lookup without writing any trace or index state. */
export async function runContextRestore(host = 'codex') {
  const env = { ...process.env, DOCTRINE_HOOK_TRACE: '0' };
  await runHook('context-restore', (input) => handleContextRestore(input, env, host), env, host);
}

if (isMain(import.meta.url)) await runContextRestore();

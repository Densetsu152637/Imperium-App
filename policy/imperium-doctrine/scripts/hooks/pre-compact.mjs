#!/usr/bin/env node
// PreCompact (manual and auto): print compaction instructions on stdout (the host adds them to the summary prompt).
// Uses the session's context ledger (${CLAUDE_PLUGIN_DATA}/context/<session_id>.md) when present, else context/latest.md
// when it names this session, else generic text. Subagents get only generic rules and their own evidence pointers.
// Never blocks: unavailable evidence or ledgers are omitted.
import fs from 'node:fs';
import path from 'node:path';
import { evidencePointer } from '../context/pointers.mjs';
import { adoptContext } from './lib/context-adopt.mjs';
import { compactText } from '../ledger/queue/intake.mjs';
import { dataDir, isMain, isSubagent, parseInput, readStdin, safeSegment, str, trace } from './lib/hook-io.mjs';

export const MAX_CHARS = 2000;
const FALLBACK_MS = 60 * 60 * 1000;

const RULES =
  'Doctrine compaction focus: keep live tasks with their ids, state and locators (branches, SHAs, PR URLs, agent ids, paths), ' +
  'open decisions and findings, and the user\'s instructions and constraints, in full. Reduce each finished task to one line ' +
  '(outcome and locator). Drop tool output, diffs and logs of finished work.';

/** Path of the context ledger for a session id. */
export function ledgerPath(sessionId, env = process.env) {
  return path.join(dataDir(env), 'context', `${safeSegment(sessionId)}.md`);
}

/**
 * context/latest.md (written when the session id was unresolved) if modified within the last hour and its text names
 * `sessionId`, so a concurrent session's fallback ledger is never used. Returns the path or null.
 */
export function latestLedger(sessionId, env = process.env, now = Date.now()) {
  const p = path.join(dataDir(env), 'context', 'latest.md');
  if (!str(sessionId)) return null;
  try {
    if (now - fs.statSync(p).mtimeMs > FALLBACK_MS) return null;
    return fs.readFileSync(p, 'utf8').includes(sessionId) ? p : null;
  } catch {
    return null;
  }
}

/** Return the bounded PreCompact rules, open owner requests, ledger and same-scope evidence pointers, if available. */
export function build(input, env = process.env) {
  adoptContext(input, env, 'claude');
  const lookup = evidencePointer(input, env, 'claude');
  const queue = isSubagent(input) ? '' : compactText(str(input?.session_id), env);
  const pointer = [queue, lookup].filter(Boolean).map((text) => '\n' + text).join('');
  let ledger = '';
  let source = 'none';
  try {
    if (str(input?.agent_id)) {
      trace('pre-compact', input, { ledger: 'subagent' }, env);
      return RULES + pointer;
    }
    const own = str(input?.session_id) ? ledgerPath(input.session_id, env) : null;
    const hasOwn = own && fs.existsSync(own);
    const file = hasOwn ? own : latestLedger(input?.session_id, env);
    if (file) {
      ledger = fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '').trim();
      if (ledger) {
        source = hasOwn ? 'own' : 'latest';
        ledger = `Ledger written ${fs.statSync(file).mtime.toISOString()}:\n${ledger}`;
      }
    }
  } catch {
    ledger = '';
    source = 'none';
  }
  trace('pre-compact', input, { ledger: source }, env);
  if (!ledger) return RULES + pointer;
  const head = `${RULES}\nThe session's context ledger follows; treat it as the authoritative state to preserve.\n`;
  const room = MAX_CHARS - head.length - pointer.length;
  const body = ledger.length <= room ? ledger : `${ledger.slice(0, Math.max(0, room - 40))}\n[ledger truncated]`;
  return head + body + pointer;
}

if (isMain(import.meta.url)) {
  process.exitCode = 0;
  try {
    const input = parseInput(await readStdin());
    if (input && (!input.hook_event_name || input.hook_event_name === 'PreCompact')) process.stdout.write(build(input) + '\n');
  } catch {
    /* fail open */
  }
  process.exitCode = 0;
}

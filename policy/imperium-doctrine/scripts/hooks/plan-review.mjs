#!/usr/bin/env node
// Stop hook, Claude Code main session only: at the end of a turn, remind root once per set of demands of its own plan
// nodes that are not closed, or closed with no critic started. It reads the plans this session's plan.mjs commands
// named. It fails open: any error, a plan tool without `review`, or review switched off means silence.
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { dataDir, isMain, isSubagent, readJsonFile, runHook, safeSegment, str } from './lib/hook-io.mjs';
import { closeCommand, hasReview, listCommand, ownWaiting } from './lib/review-tool.mjs';
import { toolCalls } from './lib/transcript-calls.mjs';

const MAX_PLANS = 3;
const MAX_KEPT = 50;
const SHELL = /^(Bash|PowerShell|Monitor)$/;
// Calls that can start a critic: a brief or workflow args that carry the node's demand.
const DISPATCH = /^(Agent|Task|Workflow|SendMessage|mcp__imperium__(start_session|send_message))$/;
const PLAN_ARG = /--plan(?:\s+|=)(?:"([^"]+)"|'([^']+)'|([^\s;&|"']+))/g;

/** A Git Bash drive path (/f/x) as Windows reads it (f:/x). */
const nativePath = (value) => (path.sep === '\\' ? value.replace(/^\/([a-zA-Z])(\/|$)/, '$1:/') : value);

/** The plans named by plan.mjs commands, newest first. A value held in a shell variable cannot be read and is skipped. */
function plansOf(calls, cwd) {
  const plans = new Set();
  for (const call of [...calls].reverse()) {
    const command = str(call.input?.command);
    if (!SHELL.test(call.name) || !command.includes('plan.mjs')) continue;
    for (const m of command.matchAll(PLAN_ARG)) {
      const value = m[1] ?? m[2] ?? m[3];
      if (/[$%`]/.test(value)) continue;
      plans.add(value.startsWith('@') ? value : path.resolve(str(call.cwd) || cwd, nativePath(value)));
      if (plans.size >= MAX_PLANS) return [...plans];
    }
  }
  return [...plans];
}

function remember(file, key) {
  const kept = readJsonFile(file)?.reminded;
  const list = Array.isArray(kept) ? kept : [];
  if (list.includes(key)) return false;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ reminded: [...list, key].slice(-MAX_KEPT) }));
  return true;
}

export function handle(input, env = process.env) {
  if (str(input.hook_event_name) !== 'Stop' || isSubagent(input)) return null;
  const session = str(input.session_id);
  if (!session || !str(input.transcript_path)) return null;
  try {
    const calls = toolCalls(input.transcript_path);
    const cwd = str(input.cwd) || process.cwd();
    const plans = plansOf(calls, cwd);
    if (!plans.length || !hasReview(env)) return null;
    // A refused or failed dispatch started no critic; one without a result yet may have.
    const dispatched = calls.filter((c) => DISPATCH.test(c.name) && !c.failed).map((c) => JSON.stringify(c.input)).join('\n');
    const lines = [];
    const demands = [];
    for (const plan of plans) {
      const waiting = ownWaiting(plan, session, env, cwd);
      const open = waiting.filter((n) => !n.batch);
      const idle = waiting.filter((n) => n.batch && !dispatched.includes(n.demand));
      if (open.length) lines.push(`${open.length} of your nodes are not closed for review: ${open.map((n) => n.id).join(', ')}. When the batch is finished, run: ${closeCommand(plan, open.map((n) => n.id), env)}, and dispatch the printed critics in that turn.`);
      if (idle.length) lines.push(`${idle.length} of your nodes are closed but no critic was started: ${idle.map((n) => n.id).join(', ')}. Dispatch the critics now (see: ${listCommand(plan, env)}).`);
      demands.push(...[...open, ...idle].map((n) => `${plan} ${n.id} ${n.demand}`));
    }
    if (!lines.length) return null;
    const key = createHash('sha256').update(demands.sort().join('\n')).digest('hex').slice(0, 16);
    if (!remember(path.join(dataDir(env), 'plan-review', `${safeSegment(session)}.json`), key)) return null;
    return { decision: 'block', reason: `Plan review reminder (shown once for this set): ${lines.join(' ')} If the batch is not finished, or the owner ordered an unreviewed build, say so and end the turn.` };
  } catch {
    return null;
  }
}

if (isMain(import.meta.url)) await runHook('plan-review', handle);

// Every use the hooks make of the plan tool's review commands (design: plan-review.md), so a change in the Tools
// release is adjusted here and nowhere else. The workflow's own forms are the block marked the same way in
// workflows/plan-check.js (a workflow script cannot import). A tool without the commands makes
// every function here answer "nothing", so the hooks stay silent.
//
// ASSUMED FORMS until the Tools release fixes them:
//   review list --plan <p> --json -> { required, waiting: [{ id, demand, session?, mine?, batch: <id>|null }] }
//   update --open "<point>"        the implementer records an open point on its own node
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { pluginRoot, str, withoutGitLocation } from './hook-io.mjs';

const TIMEOUT_MS = 4000;

export const toolPath = (env) => env.DOCTRINE_PLAN_TOOL || path.join(pluginRoot(env), 'scripts', 'plan.mjs');

function run(args, env, cwd) {
  return spawnSync(process.execPath, [toolPath(env), ...args], {
    encoding: 'utf8', timeout: TIMEOUT_MS, cwd, env: withoutGitLocation(env), windowsHide: true,
  });
}

/** True when the tool's usage line lists the review command. */
export function hasReview(env) {
  const r = run([], env);
  return /\|review\|/.test(`${r.stdout ?? ''}${r.stderr ?? ''}`);
}

/** The caller's own waiting nodes of one plan: [{ id, demand, batch }]. [] with the switch off or on any error. */
export function ownWaiting(plan, session, env, cwd) {
  const own = str(env.IMPERIUM_PLAN_SESSION) || session;
  const r = run(['review', 'list', '--plan', plan, '--json'], { ...env, CLAUDE_CODE_SESSION_ID: session }, cwd);
  if (r.status !== 0) return [];
  let out;
  try {
    out = JSON.parse(r.stdout);
  } catch {
    return [];
  }
  if (out?.required !== true || !Array.isArray(out.waiting)) return [];
  return out.waiting
    .filter((n) => n && (n.mine === true || n.session === own) && str(n.id) && str(n.demand))
    .map((n) => ({ id: n.id, demand: n.demand, batch: str(n.batch) }));
}

// Printed commands run as they stand, in Git Bash and PowerShell: full tool path, quoted paths, forward slashes.
const quoted = (value) => `"${path.sep === '\\' ? value.replaceAll('\\', '/') : value}"`;
const planTool = (env) => `node ${quoted(toolPath(env))}`;

export const closeCommand = (plan, ids, env) => `${planTool(env)} review close --plan ${quoted(plan)} --nodes ${ids.join(',')} --json`;
export const listCommand = (plan, env) => `${planTool(env)} review list --plan ${quoted(plan)}`;
export const openCommand = (env) => `${planTool(env)} update --open "<point>"`;

/** True for a shell command that records an open point. */
export const isOpenPoint = (command) => /plan\.mjs\b[\s\S]*\bupdate\b[\s\S]*\s--open[ =]/.test(command);

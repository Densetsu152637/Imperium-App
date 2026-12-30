// Where a command works and in whose name: the plan it means, whether the caller may run it there, and the line it leaves in
// the history of a live plan.
import fs from 'node:fs';
import path from 'node:path';
import { appendHistory, historyLine } from './history.mjs';
import { checkKey, locatePlan, planOfClaim, readClaimFile, refuseCopy } from './live.mjs';
import { isPrimary } from './live-primary.mjs';
import { attempt, ok, usageErr } from './result.mjs';
import { nodeRevision } from './revision.mjs';
import { checkRight, notAllowed } from './rights.mjs';

/** Which host and session this is, for claims and the history. It is a label, not a proof. */
export const hostOf = (env) => ({
  host: env.IMPERIUM_PLAN_HOST || (env.CLAUDECODE ? 'claude' : Object.keys(env).some((k) => k.startsWith('CODEX_')) ? 'codex' : 'unknown'),
  session: env.IMPERIUM_PLAN_SESSION || env.CLAUDE_CODE_SESSION_ID || '',
});

/**
 * The plan of a command, and whether the caller may run it there: { dir, live, copyOf, claimed }. Commands of a claim holder
 * find their plan from the current folder; all others get it as `given`, from --plan or the environment.
 */
export function findPlan({ env, cwd, flags, right, isRoot, given }) {
  if (right.who === 'claim' && !flags.token) {
    if (flags.plan) return usageErr(`${right.name} finds the plan by the claim of the current folder; leave --plan out`);
    const claimed = readClaimFile(cwd);
    if (!claimed.ok) return claimed;
    const at = planOfClaim(env, claimed.value.claim);
    if (!at.ok) return at;
    if (isPrimary(at.value.live) && !claimed.value.linked) return notAllowed('this live plan requires worker commands from a linked worktree', { code: 'no-claim' });
    return ok({ ...at.value, claimed: claimed.value });
  }
  if (right.name === 'live list') return ok({ dir: cwd, live: null, copyOf: null });
  if (right.name === 'live register-primary') {
    const allowed = checkRight(right, isRoot);
    if (!allowed.ok) return allowed;
    if (!given || given.startsWith('@')) return usageErr('live register-primary needs the folder in the primary checkout');
    return ok({ dir: path.resolve(cwd, given), live: null, copyOf: null });
  }
  if (!given) return usageErr('give --plan <dir or @name> (or set IMPERIUM_PLAN_DIR)');
  const at = locatePlan(env, given.startsWith('@') ? given : path.resolve(cwd, given));
  if (!at.ok) return at;
  if (at.value.noWrites && right.who !== 'any') return at.value.noWrites;
  if (at.value.copyOf && right.who !== 'any' && (isPrimary(at.value.copyOf) || !flags['branch-copy'])) return refuseCopy(at.value.copyOf);
  if (!at.value.live) return at;
  const allowed = checkRight(right, isRoot);
  if (!allowed.ok) return allowed;
  if (isPrimary(at.value.live) && right.who === 'claim' && flags.token) return notAllowed('this live plan uses the claim of the current linked worktree', { code: 'no-claim' });
  const same = right.who === 'any' ? ok(null) : checkKey(at.value.live);
  return same.ok ? at : same;
}

/** Under the plan lock, after an edit of a live plan: add its line to the history. */
export function recordEdit(ctx, command, change) {
  const who = { at: ctx.now.toISOString(), ...ctx.who, command };
  const line = change.announced ? { v: 1, ...who, nodes: [{ id: change.announced, fields: ['announcedPr'], before: null, after: null }] } : historyLine(who, change);
  if (line.plan) line.planAfter = attempt(() => nodeRevision(fs.readFileSync(path.join(ctx.dir, 'plan.json')))).value ?? null;
  const added = appendHistory(ctx.dir, line);
  if (!added.ok) ctx.onRepair(`the edit was made, but the history could not be written: ${added.error}`);
}

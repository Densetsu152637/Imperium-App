// Goal files (doctrine-goal/1): parse and validate, run each check with a timeout, and give the verdict. A goal is
// done only when every check passes; a check that times out or cannot start is false with its reason.
import { createHash } from 'node:crypto';
import path from 'node:path';
import { andThen, err, isObject, isText, ok, parseJson, pursueDir, readText, tryCatch, writeTextAtomic } from './result.mjs';
import { runCommand } from './run.mjs';

export const GOAL_SCHEMA = 'doctrine-goal/1';
export const DEFAULT_TIMEOUT_SEC = 60;
export const MAX_TIMEOUT_SEC = 3600;
const ID_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/;
const FENCE_RE = /^```json[ \t]*\r?\n([\s\S]*?)\r?\n```[ \t]*$/gm;

/** The one fenced json block of a goal file's text. */
function jsonBlock(text) {
  const blocks = [...String(text).matchAll(FENCE_RE)].map((m) => m[1]);
  return blocks.length === 1 ? ok(blocks[0]) : err(`goal file needs exactly one fenced json block (found ${blocks.length})`);
}

function checkExpect(expect, where) {
  if (expect === undefined) return ok({ exit: 0 });
  if (!isObject(expect)) return err(`${where}: expect must be an object`);
  const keys = Object.keys(expect);
  const unknown = keys.filter((k) => !['exit', 'stdout', 'stdoutRegex'].includes(k));
  if (unknown.length) return err(`${where}: unknown expect key ${unknown.join(', ')}`);
  if ('exit' in expect && !Number.isInteger(expect.exit)) return err(`${where}: expect.exit must be an integer`);
  if ('stdout' in expect && typeof expect.stdout !== 'string') return err(`${where}: expect.stdout must be a string`);
  if ('stdoutRegex' in expect) {
    if (typeof expect.stdoutRegex !== 'string') return err(`${where}: expect.stdoutRegex must be a string`);
    const re = tryCatch(() => new RegExp(expect.stdoutRegex));
    if (!re.ok) return err(`${where}: expect.stdoutRegex is invalid: ${re.error}`);
  }
  return ok({ exit: 0, ...expect });
}

function checkOne(c, i, seen) {
  const where = `checks[${i}]`;
  if (!isObject(c)) return err(`${where} must be an object`);
  if (typeof c.id !== 'string' || !ID_RE.test(c.id)) return err(`${where}: id must match ${ID_RE}`);
  if (seen.has(c.id)) return err(`${where}: duplicate id ${c.id}`);
  if (!isText(c.cmd)) return err(`${where} (${c.id}): cmd must be a non-empty string`);
  const t = c.timeoutSec ?? DEFAULT_TIMEOUT_SEC;
  if (typeof t !== 'number' || !(t > 0) || t > MAX_TIMEOUT_SEC) return err(`${where} (${c.id}): timeoutSec must be in (0, ${MAX_TIMEOUT_SEC}]`);
  return andThen(checkExpect(c.expect, `${where} (${c.id})`), (expect) =>
    ok({ id: c.id, statement: typeof c.statement === 'string' ? c.statement : '', cmd: c.cmd, expect, timeoutSec: t }));
}

/** A parsed goal object validated against doctrine-goal/1. */
export function validateGoal(g) {
  if (!isObject(g)) return err('goal must be a JSON object');
  if (g.schema !== GOAL_SCHEMA) return err(`schema must be "${GOAL_SCHEMA}"`);
  if (typeof g.id !== 'string' || !ID_RE.test(g.id)) return err(`id must match ${ID_RE}`);
  if (!isText(g.text)) return err('text must be a non-empty string');
  if (!Array.isArray(g.checks)) return err('checks must be an array');
  const seen = new Set();
  const checks = [];
  for (const [i, c] of g.checks.entries()) {
    const r = checkOne(c, i, seen);
    if (!r.ok) return r;
    seen.add(r.value.id);
    checks.push(r.value);
  }
  return ok({ ...g, checks });
}

/** A goal file's text parsed and validated. */
export const parseGoalText = (text) => andThen(andThen(jsonBlock(text), parseJson), validateGoal);

/** SHA-256 of a goal file's text, to tell whether it changed since the last check run. */
export const hashText = (text) => createHash('sha256').update(String(text)).digest('hex');

/** One check's outcome from a finished command run: pass, and a reason when false. */
export function judge(check, run) {
  const cleanup = run.cleanupError ? ' (cleanup unconfirmed: ' + run.cleanupError + ')' : '';
  if (run.timedOut) return { pass: false, reason: 'timeout' + cleanup };
  if (run.startError) return { pass: false, reason: 'cannot start: ' + run.startError + cleanup };
  if (run.cleanupError) return { pass: false, reason: 'check failed' + cleanup };
  const { expect } = check;
  if (run.exit !== expect.exit) return { pass: false, reason: `exit ${run.exit ?? 'none'} (expected ${expect.exit})` };
  const out = run.stdout.trim();
  if ('stdout' in expect && out !== expect.stdout.trim()) return { pass: false, reason: `stdout ${JSON.stringify(out.slice(0, 80))} (expected ${JSON.stringify(expect.stdout.trim())})` };
  if ('stdoutRegex' in expect && !new RegExp(expect.stdoutRegex).test(out)) return { pass: false, reason: `stdout does not match ${expect.stdoutRegex}` };
  return { pass: true, reason: '' };
}

/** Run checks in order, recording later checks as skipped if cleanup cannot be confirmed. */
export async function runChecks(goal, deps = {}) {
  const run = deps.run ?? runCommand;
  const now = deps.now ?? (() => new Date());
  const results = [];
  let cleanupFailed = null;
  for (const check of goal.checks) {
    const start = Date.now();
    const at = now().toISOString();
    if (cleanupFailed) {
      results.push({ id: check.id, pass: false, reason: 'skipped after unconfirmed cleanup of ' + cleanupFailed, ms: 0, at });
      continue;
    }
    const r = await run(check.cmd, { timeoutMs: check.timeoutSec * 1000, cwd: deps.cwd });
    if (r.cleanupError) cleanupFailed = check.id;
    results.push({ id: check.id, ...judge(check, r), ms: Date.now() - start, at });
  }
  return results;
}

/** The verdict over check results: done only when there is at least one check and every check passed. */
export function verdict(results) {
  const failing = results.filter((r) => !r.pass).map((r) => r.id);
  if (results.length === 0) return { done: false, failing: [], line: 'not done: the goal has no checks' };
  return failing.length === 0 ? { done: true, failing, line: 'done' } : { done: false, failing, line: `not done: ${failing.join(', ')}` };
}

/** The data folder of one goal: ${CLAUDE_PLUGIN_DATA}/pursue/goals/<id>. */
export const goalDir = (env, id) => path.join(pursueDir(env), 'goals', id);

/** The default goal file path of an id. */
export const goalFilePath = (env, id) => path.join(goalDir(env, id), 'goal.md');

/** Load a goal from a file path: { goal, text, hash, file }. */
export function loadGoal(file) {
  return andThen(readText(file), (text) => {
    const g = parseGoalText(text);
    return g.ok ? ok({ goal: g.value, text, hash: hashText(text), file }) : err(`${file}: ${g.error}`);
  });
}

/** The text of a new goal file with no checks yet. */
export function goalTemplate(id, text) {
  const body = JSON.stringify({ schema: GOAL_SCHEMA, id, text, checks: [] }, null, 2);
  return `# Goal ${id}\n\n${text}\n\nAdd one check per boolean condition (id, statement, cmd, optional expect and timeoutSec).\n\n\`\`\`json\n${body}\n\`\`\`\n`;
}

/** Write a new goal file; refuses to overwrite. */
export function initGoal(file, id, text, exists) {
  if (!ID_RE.test(id)) return err(`id must match ${ID_RE}`);
  if (!isText(text)) return err('text must be a non-empty string');
  if (exists(file)) return err(`${file} already exists`);
  return writeTextAtomic(file, goalTemplate(id, text));
}

/** Record of a check run, stored as last-check.json beside the goal's data. */
export function checkRecord(loaded, results, at) {
  const v = verdict(results);
  return { at, file: loaded.file, hash: loaded.hash, done: v.done, failing: v.failing, line: v.line, results };
}

/** Whether a goal may close: the last run said done and the goal file has not changed since. */
export function closeVerdict(loaded, last) {
  if (!last) return err('no check run recorded; run `goal check` first');
  if (!last.done) return err(`last check run said "${last.line}"`);
  if (last.hash !== loaded.hash) return err('the goal file changed since the last check run; run `goal check` again');
  return ok(true);
}

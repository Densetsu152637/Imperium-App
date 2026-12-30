// Reading and editing a plan for the commands of plan.mjs, with many processes at work.
// Readers take no lock: they prove that no writer was active while they read. Writers hold the lock, and check under it
// that what the caller had read is still true.
// ctx: { dir, expected (--if-revision), guards ({ nodes: Map<id, rev>, graph }), io, lockWaitMs, progress, onRepair,
// onSaved (gets what an edit changed, under the lock; the history of a live plan) }.
import fs from 'node:fs';
import path from 'node:path';
import { attempt, err, ok } from './result.mjs';
import { savePrimaryChanges } from './primary-commit.mjs';
import { graphRevision, nodeRevision } from './revision.mjs';
import { validateNode } from './schema.mjs';
import { cloneState, loadPlan, nodeFile, planPaths, planRevision, readNodeFile, readPlanDoc, saveState, withLock } from './store.mjs';
import { hasTransaction, sleep, sweepTemps, whenFree } from './transaction.mjs';

/** Exit code when a node or the graph is no longer what the caller read. */
const CONFLICT_EXIT = 5;
const CLEAN_TRIES = 8;

/** Compare the whole plan with --if-revision before using the snapshot for either a decision or an edit. */
export function loadSnapshot(ctx, options) {
  const state = loadPlan(ctx.dir, options);
  if (!state.ok || ctx.expected === undefined) return state;
  return planRevision(state.value) === ctx.expected ? state : err('stale revision: read the plan again before editing');
}

/** A read-only scheduling snapshot can isolate a malformed check while preserving the rest of the graph. */
export const loadScheduleSnapshot = (ctx, options) => loadSnapshot(ctx, { ...options, forScheduling: true });

/** Name, inode, exact time and size of every plan file, as one text; null while a writer is or was at work. */
function marks(dir) {
  const p = planPaths(dir);
  const isQuiet = () => !fs.lstatSync(p.lock, { throwIfNoEntry: false }) && !hasTransaction(dir);
  const mark = (file) => {
    const s = fs.statSync(file, { bigint: true });
    return `${file}:${s.ino}:${s.mtimeNs}:${s.size}`;
  };
  return {
    isQuiet: () => attempt(isQuiet).value === true,
    note: () => attempt(() => [mark(p.plan), ...fs.readdirSync(p.nodes).filter((f) => f.endsWith('.json')).sort().map((f) => mark(path.join(p.nodes, f)))].join('\n')).value ?? null,
  };
}

/**
 * Load without the lock, or return null when no try was clean. The look for the lock is the first and the last thing, so
 * a writer that was active at any moment shows itself by its lock or by a changed file.
 */
function readClean(ctx, load) {
  const at = marks(ctx.dir);
  for (let n = 0; n < CLEAN_TRIES; n += 1) {
    if (n > 0) sleep(5 + (20 * n) / (CLEAN_TRIES - 1));
    if (!at.isQuiet()) continue;
    const before = at.note();
    let isWhole = before !== null;
    const state = isWhole ? load(ctx, { onUnreadable: () => { isWhole = false; } }) : null;
    if (isWhole && at.note() === before && at.isQuiet()) return state;
  }
  return null;
}

/** Give fn a whole snapshot: without the lock when that can be proved, otherwise under it. */
export function reading(ctx, fn, load = loadSnapshot) {
  const state = readClean(ctx, load);
  if (state) return state.ok ? attemptResult(() => fn(state.value)) : state;
  return readingLocked(ctx, fn, load);
}

/** The same always under the lock, for commands that also write files (render, view). */
export function readingLocked(ctx, fn, load = loadSnapshot) {
  return withLock(ctx.dir, () => {
    const state = load(ctx);
    return state.ok ? fn(state.value) : state;
  }, ctx);
}

const attemptResult = (fn) => {
  const r = attempt(fn);
  return r.ok ? r.value : r;
};

/**
 * One node for `show`: { node, revision } from its own file, which needs no proof. Null when only the whole plan can answer
 * (an alias, a moved or unsound node, --if-revision).
 */
export function readOneNode(ctx, id) {
  if (ctx.expected !== undefined || hasTransaction(ctx.dir) || !fs.existsSync(planPaths(ctx.dir).plan)) return null;
  return readNodeFile(ctx.dir, id);
}

const conflict = (message, data) => ({ ...err(message), exit: CONFLICT_EXIT, data: { code: 'conflict', ...data } });

/** Under the lock: '' of the guards, or the conflict. `graphOf` returns the state for --if-graph. */
export function checkGuards(ctx, graphOf, { allowMalformed = false } = {}) {
  const { nodes = new Map(), graph } = ctx.guards ?? {};
  const conflicts = [...nodes].flatMap(([id, expected]) => {
    const now = readNodeFile(ctx.dir, id, { allowMalformed });
    return now?.revision === expected ? [] : [{ id, nodeRevision: now?.revision ?? null, node: now?.node ?? null }];
  });
  const present = graph === undefined ? undefined : graphRevision(graphOf());
  const isGraphStale = graph !== present;
  if (!conflicts.length && !isGraphStale) return ok(null);
  const parts = [
    ...conflicts.map((c) => (c.node ? `${c.id} changed since you read it (now ${c.nodeRevision})` : `${c.id} is gone`)),
    ...(isGraphStale ? [`the graph changed since you read it (now ${present})`] : []),
  ];
  return conflict(`${parts.join('; ')}; nothing was written. Look at the present state and decide again`, { ...(conflicts.length ? { conflicts } : {}), ...(isGraphStale ? { graph: present } : {}) });
}

/**
 * Under the lock: save, then add to the command's data what the written nodes are now, so the caller can go on without
 * another read. `before.revisions` gives the node revisions before the edit, as far as they are known.
 */
export function saveAndReport(ctx, before, after, done, mode) {
  const write = ctx.live?.mode === 'primary' ? (changes) => savePrimaryChanges(ctx.primaryCommit, changes, ctx.io) : undefined;
  const saved = saveState(ctx.dir, before, after, ctx.io, mode, write);
  if (!saved.ok) return saved;
  const revisionNow = (id) => attempt(() => nodeRevision(whenFree(() => fs.readFileSync(nodeFile(ctx.dir, id))))).value ?? null;
  const nodeRevisions = Object.fromEntries(saved.value.written.map((id) => [id, revisionNow(id)]));
  const isChanged = saved.value.written.length > 0 || before.nodes.size !== after.nodes.size || JSON.stringify(before.plan) !== JSON.stringify(after.plan);
  if (isChanged) ctx.onSaved?.({ before, after, written: saved.value.written, was: (id) => before.revisions?.get(id) ?? null, now: (id) => nodeRevisions[id] ?? null });
  const { data } = done.value;
  const main = [data?.id, data?.into, data?.from].find((id) => typeof id === 'string' && after.nodes.has(id));
  return ok({ ...done.value, nodeRevisions, ...(data ? { data: { ...data, ...(main ? { nodeRevision: nodeRevisions[main] ?? revisionNow(main) } : {}), nodeRevisions } } : {}) });
}

/** Run an edit under the lock: load, check the guards, apply to a clone, save only the difference, all or nothing. */
export function editing(ctx, fn, mode) {
  return withLock(ctx.dir, () => editPlanLocked(ctx, fn, mode), ctx);
}

/** Apply a whole-plan edit while the caller already holds the plan lock. */
export function editPlanLocked(ctx, fn, mode) {
  sweepTemps(ctx.dir);
  const repairing = mode === 'repair-acceptance';
  const before = loadSnapshot(ctx, { forScheduling: repairing || mode === 'claim' });
  if (!before.ok) return before;
  const guarded = checkGuards(ctx, () => before.value, { allowMalformed: repairing });
  if (!guarded.ok) return guarded;
  const after = cloneState(before.value);
  const done = fn(after, before.value);
  return done.ok ? saveAndReport(ctx, before.value, after, done, mode) : done;
}

/**
 * The same for an edit that touches one node and at most plan.json: only these two files are read, so the lock is held
 * briefly and a fault in another node does not matter. The state given to fn holds only that node.
 */
export const editingNode = (ctx, id, fn) => withLock(ctx.dir, () => editNodeLocked(ctx, id, fn), ctx);

// A guarded claim can read the whole graph through other malformed checks, but its own node must be valid before editing.
function validatedClaimEdit(id, fn) {
  return (state) => {
    const node = state.nodes.get(id);
    const problems = node ? validateNode(node, state.plan.schema) : [];
    return problems.length ? err(`${id}: ${problems[0]}`) : fn(state);
  };
}

/** editingNode for a caller that holds the lock already. */
export function editNodeLocked(ctx, id, fn, mode) {
  const isWhole = ctx.expected !== undefined || ctx.guards?.graph !== undefined;
  const plan = isWhole ? null : readPlanDoc(ctx.dir, { allowMalformed: mode === 'claim' });
  const own = plan && readNodeFile(ctx.dir, id);
  if (!own) return editPlanLocked(ctx, mode === 'claim' ? validatedClaimEdit(id, fn) : fn, mode);
  sweepTemps(ctx.dir);
  const guarded = checkGuards(ctx);
  if (!guarded.ok) return guarded;
  const before = { plan, nodes: new Map([[id, own.node]]), revisions: new Map([[id, own.revision]]) };
  const after = cloneState(before);
  const done = fn(after, before);
  return done.ok ? saveAndReport(ctx, before, after, done, mode) : done;
}

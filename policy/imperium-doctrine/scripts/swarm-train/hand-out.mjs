// Handing out forests, build folders and disk space to several runs of one train, and removing finished worktrees.
// The project's plan tool (0.6.0 or later) decides what may start when it is given; what it cannot offer yet, a forest
// whose parents are built but not merged, is claimed by marker. Replace `claimForest` when the plan tool learns that.
import { spawnSync } from 'node:child_process';
import { existsSync, statfsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { listWorktrees, samePath } from '../retire/inspect.mjs';
import { retireWorktree } from '../retire/retire.mjs';
import { askedPaths } from './ask-path.mjs';
import { unansweredOf } from './plan-kinds.mjs';
import { admitted } from './plan-review.mjs';
import { ancestry, claim, leftOpen, logEvent, readEvents, readJson, readKind, release, slug, writeJson } from './state.mjs';
import { undosOf } from './undo.mjs';

const pause = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const list = (value) => String(value || '').split(',').map((item) => item.trim()).filter(Boolean);
const run = (command, args, { cwd } = {}) => {
  const r = spawnSync(command, args, { cwd, encoding: 'utf8', windowsHide: true });
  return { ok: r.status === 0, status: r.status, out: `${r.stdout || ''}${r.stderr || ''}`, stdout: r.stdout || '' };
};

export function freeGB(path) {
  let folder = path;
  while (!existsSync(folder) && dirname(folder) !== folder) folder = dirname(folder);
  const { bavail, bsize } = statfsSync(folder);
  return Math.floor((bavail * bsize) / 1024 ** 3);
}

const plan = (options, args) => {
  const r = run(process.execPath, [options['plan-tool'], '--plan', options.plan, '--json', ...args]);
  try { return { ...r, data: JSON.parse(r.stdout) }; } catch { return { ...r, data: null }; }
};

/**
 * One forest for one runner: { claimed }, { taken: true } when somebody else has it, { waiting: why } when a decision
 * comes first, { later: true } when a writer of the same file has to finish, or { full: true } when `over()` finds the limit
 * passed by a claim that another run made meanwhile. Each run counts after its own marker lies there, so the last one sees all.
 */
function claimForest(state, id, runner, options, over) {
  const path = join(state, 'claim', `${slug(id)}.json`);
  const mine = existsSync(path) && readJson(path)?.holder === runner;
  if (claim(state, 'claim', id, runner) !== runner) return { taken: true };
  if (over()) { release(state, 'claim', id); return { full: true }; }
  if (!options['plan-tool']) return { claimed: { id } };
  // This run had it before an interruption: the plan still names us, and asking again would answer `running`.
  const before = readJson(path) || { id, holder: runner, at: new Date().toISOString() };
  if (before.handed) return { claimed: before.handed };
  // The plan has given the forest by now: a marker that cannot be completed loses the note, not the forest.
  const handed = (claimed) => { try { writeJson(path, { ...before, handed: claimed }); } catch { /* asked again, the plan names us */ } return { claimed }; };
  const r = plan(options, ['next', '--only', id, '--checkout', options.checkout, '--into', options.into, '--holder', `swarm-${runner}`]);
  const row = r.data?.claimed?.find((entry) => entry.id === id);
  if (row) return handed({ id, branch: row.branch, worktree: row.worktree });
  const why = r.data?.waiting?.find((entry) => entry.id === id);
  // No tool offers a forest above an unmerged parent yet: the marker decides.
  if (['dependency', 'not-contained'].includes(why?.code)) return handed({ id });
  // The plan names this run already: an earlier call got the forest and could not write it down.
  if (why?.code === 'running' && (why.holder ? why.holder === `swarm-${runner}` : mine)) return handed({ id, ...(why.branch ? { branch: why.branch } : {}), ...(why.worktree ? { worktree: why.worktree } : {}) });
  release(state, 'claim', id);
  // Without its answer somebody else may hold the forest in the plan, so an old or failing tool stops the run.
  if (!why) throw new Error(`the plan tool did not hand out ${id}${r.status === 2 ? ' (it has no `next`: leave planTool out)' : ''}: ${r.out.trim().slice(0, 300)}`);
  if (why.code === 'running') return { taken: true };
  return ['file-limit', 'slots'].includes(why.code) ? { later: true } : { waiting: why.why || why.code };
}

/** Worktrees that exist, with what became of their forest, and the ids handed out that have none yet. */
function worktreesOf(state) {
  const started = readKind(state, 'started').filter((entry) => entry.worktree);
  const built = new Set(readKind(state, 'built').map((entry) => entry.id));
  const ended = new Map(readEvents(state).filter((event) => event.kind === 'ended').map((event) => [event.id, event]));
  const starts = readKind(state, 'claim').filter(({ id, at }) => !built.has(id) && !started.some((entry) => entry.id === id) && !(ended.get(id)?.at >= at)).map((entry) => entry.id);
  return { starts, kept: started.filter((entry) => existsSync(entry.worktree)).map((entry) => ({ path: entry.worktree, name: `${entry.id} (${ended.get(entry.id)?.state || (built.has(entry.id) ? 'built' : 'started')})` })) };
}
const NAMED = 10;

/**
 * Claim up to `count` of the wanted forests, and return the news of the other runs since `since`. With `wait`, sleep
 * until there is something to say or the time is up.
 */
export function take(state, options) {
  const runner = String(options.runner || 1);
  const want = list(options.want);
  for (const entry of list(options.ended)) {
    const [id, value] = entry.split('=');
    logEvent(state, { kind: 'ended', id, state: value, runner });
    if (options['plan-tool']) plan(options, ['requeue', id, '--note', `swarm train: ${value}`]);
  }
  const until = Date.now() + Number(options.wait || 0) * 1000;
  for (;;) {
    const result = { claimed: [], taken: [], built: [], reviews: [], ended: [], fixed: [], admitted: [], released: [], low: '', cursor: Number(options.since || 0) };
    if (options['min-free'] && freeGB(state) < Number(options['min-free'])) result.low = `less than ${options['min-free']} GB free (${freeGB(state)} GB)`;
    let full = '';
    const roomNow = () => {
      if (!options['max-worktrees']) return Infinity;
      const { kept, starts } = worktreesOf(state);
      full = `${kept.length} worktrees${starts.length ? ` and ${starts.length} handed out without one yet (${starts.slice(0, NAMED).join(', ')})` : ''}, the limit is ${options['max-worktrees']}${kept.length ? `; there are: ${kept.slice(0, NAMED).map((tree) => `${tree.name} ${tree.path}`).join(', ')}${kept.length > NAMED ? ` and ${kept.length - NAMED} more` : ''}` : ''}`;
      return Number(options['max-worktrees']) - kept.length - starts.length;
    };
    // What this run holds already is counted: it gets that again after an interruption, also at the limit.
    const held = new Set(readKind(state, 'claim').filter((entry) => entry.holder === runner).map((entry) => entry.id));
    const short = result.low;
    if (!short && roomNow() <= 0) result.low = full;
    let refused = 0;
    for (let i = 0; i < want.length; i++) {
      const id = want[i];
      if (short || result.claimed.length >= Number(options.count || 0)) break;
      // Making a worktree takes time in which other runs claim, so the places are counted again for each forest.
      if (!held.has(id) && (refused > 3 || roomNow() <= 0)) { result.low = result.low || full; continue; }
      let answer = {};
      // What was claimed before a failure is still handed over; the failure ends the handing out.
      try { answer = claimForest(state, id, runner, options, () => !held.has(id) && roomNow() < 0); } catch (error) { result.low = error.message; break; }
      if (answer.claimed) { result.claimed.push(answer.claimed); }
      // Two runs that saw each other's marker both step back; after an uneven pause one of them gets the place.
      else if (answer.full) { refused++; i--; pause(20 + Math.random() * 200); }
      else if (answer.taken) result.taken.push(id);
      else if (answer.waiting) result.ended.push({ id, state: 'blocked', because: answer.waiting });
    }
    const events = readEvents(state);
    // After a resume the log is read from its start: an end that root took back is no news.
    const released = new Map(events.map((event, i) => [event.kind === 'released' ? event.id : '', i]));
    for (const [i, event] of [...events.entries()].slice(result.cursor).filter(([, entry]) => entry.runner !== runner)) {
      if (event.kind === 'built') {
        // The lead knows of this forest only what is told here, so what its builder left open comes with it.
        const marker = readJson(join(state, 'built', `${slug(event.id)}.json`));
        result.built.push({ id: event.id, sha: event.sha, branch: event.branch || `node/${slug(event.id)}`, worktree: event.worktree || '', askedPaths: askedPaths(state, { for: event.id }), ...leftOpen(marker || { id: event.id }), tests: marker?.tests || [], noTests: marker?.noTests || '', undos: undosOf(state).filter((undo) => undo.unit === event.id) });
      }
      if (event.kind === 'review') {
        const marker = readKind(state, 'review').find((entry) => entry.id === event.id);
        if (marker) result.reviews.push({ id: marker.id, sha: marker.sha, findings: marker.findings || [], coveredAll: marker.coveredAll !== false, moreFindings: Boolean(marker.moreFindings), securityTouched: Boolean(marker.securityTouched) });
      }
      if (event.kind === 'admitted' && !result.admitted.some((entry) => entry.id === event.id)) result.admitted.push(...admitted(state, event));
      if (event.kind === 'released') result.released.push(event.id);
      if (event.kind === 'fixed') result.fixed.push(event.id);
      if (event.kind === 'ended' && !(released.get(event.id) > i)) result.ended.push({ id: event.id, state: event.state, because: `run ${event.runner}` });
    }
    result.cursor = events.length;
    for (const entry of result.built) entry.unanswered = unansweredOf(state, entry.id);
    const news = ['claimed', 'taken', 'built', 'reviews', 'ended', 'fixed', 'admitted', 'released'].some((key) => result[key].length);
    if (news || Date.now() >= until) return result;
    pause(Math.min(5000, Math.max(50, until - Date.now())));
  }
}

/** Give back what a run that is gone had claimed and not built, and tell the runs that go on. */
export function releaseClaims(state, options) {
  const built = readKind(state, 'built').map((entry) => entry.id);
  const mine = readKind(state, 'claim').filter((entry) => entry.holder === String(options.runner) && !built.includes(entry.id));
  for (const entry of mine) {
    if (options['plan-tool'] && entry.handed) plan(options, ['requeue', entry.id, '--note', 'swarm train: its run is gone']);
    release(state, 'claim', entry.id);
    logEvent(state, { kind: 'released', id: entry.id, runner: 'root' });
  }
  return mine.map((entry) => entry.id);
}

/** A shared build folder for one holder at a time; the holder gets its own again. Returns { folder } or { folder: '' }. */
export function takeTarget(state, { holder, dir, ...options }) {
  const folders = [dir].flat().filter(Boolean);
  if (!holder || !folders.length) throw new Error('target take needs --holder and at least one --dir');
  const own = readKind(state, 'target').find((entry) => entry.holder === holder);
  if (own) return { folder: own.id };
  for (const folder of folders) {
    if (options['min-free'] && freeGB(folder) < Number(options['min-free'])) continue;
    if (claim(state, 'target', folder, holder) === holder) return { folder };
  }
  return { folder: '' };
}

export function releaseTargets(state, holder) {
  for (const entry of readKind(state, 'target')) if (entry.holder === holder) release(state, 'target', entry.id);
}

/**
 * Whether the work of a started worktree is done and at this head. A head that the train holds says nothing alone: a builder
 * that has just started stands on such a one. A forest is done when it was marked built, a repair when it marked an item
 * fixed by a commit that its start did not hold yet. One that only recorded an undo has no such commit: `ended` names it, from
 * the run that got its answer.
 */
function doneAt(state, entry, head, holds, ended) {
  if (ended.includes(entry.id)) return true;
  if (readKind(state, 'built').some((mark) => mark.id === entry.id && holds(mark.sha, head))) return true;
  return /^repair\//.test(entry.branch) && readKind(state, 'fixed').some((mark) => holds(mark.sha, head) && !holds(mark.sha, entry.sha));
}

/**
 * Remove the worktrees this run recorded as made by itself whose work is done and in the joined train. One whose work is under
 * way is never touched; `release` frees the forest of a builder that died. The retire step refuses anything with
 * uncommitted work and never forces; branches stay. `holds(sha, ref)` answers from the history that `status` read, so a kept worktree costs no Git call. Removing one takes Git a
 * part of a second, so a call ends after `seconds` of it and names the rest `later`: the next one goes on there.
 */
export function clean(state, { repo, train, head, holds = ancestry(repo, []).holds, seconds = 10, ended }) {
  const made = readKind(state, 'started').filter((entry) => entry.worktree && entry.branch && entry.branch !== train);
  const inspect = (command, args, options) => run(command, args, options);
  const found = head ? listWorktrees(inspect, repo) : { ok: false };
  const trees = Array.isArray(found) ? found : found.value || [];
  const start = Date.now();
  let removed = 0;
  return trees.flatMap((tree) => {
    const entry = made.find((item) => samePath(item.worktree, tree.path) && item.branch === tree.branch);
    if (!entry) return [];
    if (removed && Date.now() - start >= Number(seconds) * 1000) return [{ id: entry.id, worktree: tree.path, status: 'later', reason: 'the next clean looks at it' }];
    const why = !holds(tree.head, head) ? 'head is not in the train' : doneAt(state, entry, tree.head, holds, String(ended || '').split(',')) ? '' : 'its work is not marked done';
    const { status, reason } = !why ? retireWorktree(inspect, { ...tree, branch: null }, { repo, cwd: process.cwd(), mergedHeads: new Set([tree.head]), dryRun: false }) : { status: 'retained', reason: why };
    if (status === 'retired') removed++;
    return [{ id: entry.id, worktree: tree.path, status, ...(reason ? { reason } : {}) }];
  });
}

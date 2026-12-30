// Plan directory I/O: layout, stable serialisation, the plan lock, all-or-nothing commits and loading.
//   <plan>/plan.json                 the plan document
//   <plan>/nodes/<id-slug>.json      one file per node, so parallel PRs rarely conflict
//   <plan>/.plan.lock                serialises writers; readers may prove that none was active (snapshot.mjs)
//   <plan>/.plan.txn.json            a change of several files that is under way or was interrupted (transaction.mjs)
// Every function returns a Result and none throws.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { attempt, err, ok } from './result.mjs';
import { nodeRevision } from './revision.mjs';
import { primaryAtLock } from './primary-git.mjs';
import { FOREST_SCHEMA_VERSION, malformedRequirements, requirementsOn } from './requirements.mjs';
import { ID_RE, normalizeNode, renameNodeRepos, renamePlanRepos, validateNode, validatePlanDoc } from './schema.mjs';
import { commitChanges, hasTransaction, pidGone, repairTransaction, sleep, whenFree } from './transaction.mjs';

export { commitChanges };

const LOCK_STALE_MS = 30000;
// Longer than the recovery of a dead owner's lock, so a crash elsewhere delays a command but does not fail it.
const LOCK_WAIT_MS = 45000;
const LOCK_NEWS_MS = 2000;

export const planPaths = (dir) => ({
  dir,
  plan: path.join(dir, 'plan.json'),
  nodes: path.join(dir, 'nodes'),
  lock: path.join(dir, '.plan.lock'),
});

/** File-name form of an ID: lower case, anything outside a-z 0-9 . _ - becomes a dash. */
export const slug = (id) => String(id).toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '');
const WIN_RESERVED = /^(con|prn|aux|nul|com[0-9]|lpt[0-9])$/;
/** True when the file name for this ID is a Windows device name (con.json cannot be created there, even with an extension). */
export const isReservedSlug = (id) => WIN_RESERVED.test(slug(id).split('.')[0]);
export const nodeFile = (dir, id) => path.join(planPaths(dir).nodes, `${slug(id)}.json`);

/** Copy with every object's keys sorted, so output does not depend on insertion order. */
export function sortKeys(v) {
  if (Array.isArray(v)) return v.map(sortKeys);
  if (v && typeof v === 'object') return Object.fromEntries(Object.keys(v).sort().map((k) => [k, sortKeys(v[k])]));
  return v;
}
/** The text of a plan file: sorted keys, two-space indent, LF, trailing newline. */
export const stringify = (v) => `${JSON.stringify(sortKeys(v), null, 2)}\n`;

/** Return a SHA-256 hex fingerprint of all loaded plan data. The loader orders nodes by filename. */
export function planRevision({ plan, nodes }) {
  return createHash('sha256').update(stringify({ plan, nodes: [...nodes.values()] })).digest('hex');
}

const OWNER_RE = /^(\d+)(?:-[a-z0-9]+)?\n?$/;

/**
 * True when a lock or recovery guard may be removed: it is older than the stale window and its owner is gone. A file
 * with no readable owner (its creator died before writing the token) is orphaned once it is old. A file whose owner
 * is alive is never orphaned, however old it is.
 */
function orphaned(file, io = fs) {
  const text = io.readFileSync(file, 'utf8');
  if (Date.now() - io.statSync(file).mtimeMs <= LOCK_STALE_MS) return false;
  const owner = OWNER_RE.exec(text);
  if (!owner) return true;
  if (!pidGone(Number(owner[1]))) return false;
  // A holder can release its lock while exiting. After confirming it is gone, ensure the path still names its token.
  return io.readFileSync(file, 'utf8') === text;
}

/** What tells one guard file from another written under the same name: its modification time and text. */
const identity = (file, io) => `${io.statSync(file).mtimeMs}\n${io.readFileSync(file, 'utf8')}`;

/**
 * Take the exclusive recovery guard and return the guard files to remove afterwards, in order. An orphaned guard is
 * never removed to take it over, since a slower contender would then remove the replacement. Contenders claim a
 * successor name derived from that orphan with the exclusive-create flag (and so on while successors are orphaned),
 * so only one wins. The name hashes the orphan's file name, never its path: contenders may spell the plan directory
 * differently (drive or directory case, a junction). Throws when the guard is busy, which the caller reports as not
 * taken. Exported, with the fs functions as io, only so tests can interleave contenders.
 */
export function takeGuard(recovery, token, io = fs) {
  const dead = [];
  let file = recovery;
  for (;;) {
    try {
      io.writeFileSync(file, token, { flag: 'wx' });
      break;
    } catch (e) {
      if (e.code !== 'EEXIST') throw e;
      const seen = identity(file, io);
      if (!orphaned(file, io)) throw e;
      dead.push({ file, seen });
      const orphan = createHash('sha256').update(`${path.basename(file)}\n${seen}`).digest('hex').slice(0, 16);
      file = `${recovery}.${orphan}`;
    }
  }
  // An earlier winner removes the orphans before its own successor. If any is gone or replaced, this claim is late.
  if (!dead.every((d) => attempt(() => identity(d.file, io) === d.seen).value === true)) {
    io.unlinkSync(file);
    throw new Error('the recovery guard changed while it was being taken');
  }
  return [...dead.map((d) => d.file), file];
}

function reclaimStaleLock(lock) {
  const recovery = `${lock}.reap`;
  const stale = attempt(() => orphaned(lock));
  if (!stale.ok || !stale.value) return false;
  const guardToken = `${process.pid}-${Math.random().toString(36).slice(2)}\n`;
  const guard = attempt(() => takeGuard(recovery, guardToken));
  if (!guard.ok) return false;
  try {
    // Recheck under exclusive recovery ownership. A competing writer may have already replaced the stale lock.
    const removed = attempt(() => {
      if (!orphaned(lock)) return false;
      fs.unlinkSync(lock);
      return true;
    });
    return removed.ok && removed.value;
  } finally {
    // Orphans first and our own last, the order takeGuard's late-claim check relies on.
    for (const file of guard.value) attempt(() => fs.unlinkSync(file));
  }
}

/**
 * Run fn (which returns a Result) while holding the plan lock, a file created exclusively in the plan directory.
 * A lock older than 30 s is recovered only after confirming its holder is dead under an exclusive recovery guard;
 * a guard or lock left empty or orphaned by a dead process is recovered the same way, so no leftover blocks recovery.
 * A live lock holds a unique token and is removed only by its owner when fn ends or on normal process exit.
 * A change that a dead process left unfinished is repaired first, or fn does not run (exit code 8).
 * opts.lockWaitMs: how long to wait for a busy lock (default 45 s). opts.progress gets one line after 2 s of waiting;
 * opts.onRepair gets a note about a repair. opts.keepTransaction runs fn beside an unfinished change (command repair).
 * opts.revalidatePlace checks a resolved plan location under the lock before any recovery or edit.
 */
export function withLock(dir, fn, opts = {}) {
  if (!fs.existsSync(dir)) return err(`no plan directory ${dir}`);
  return holdLock(planPaths(dir).lock, (token) => {
    const current = opts.revalidatePlace?.();
    if (current && !current.ok) return current;
    const primary = opts.live?.mode === 'primary';
    if (!opts.keepTransaction && hasTransaction(dir)) {
      if (primary) return err('an interrupted roadmap transaction is pending; use plan repair before editing the primary roadmap');
      const repaired = repairTransaction(dir);
      if (!repaired.ok) return repaired;
      opts.onRepair?.(repaired.value);
    }
    if (!primary) return fn();
    // The CLI context belongs to one command. Pin its Git parent only once this writer owns the graph lock.
    opts.primaryCommit = primaryAtLock(dir, opts.live, token);
    try {
      return fn();
    } finally {
      delete opts.primaryCommit;
    }
  }, opts);
}

/**
 * Hold any lock file that follows the rules of the plan lock while fn runs. opts.busy(process ID or null) words the
 * refusal when it stays busy.
 */
export function holdLock(lock, fn, opts = {}) {
  const waitMs = opts.lockWaitMs ?? LOCK_WAIT_MS;
  if (!Number.isFinite(waitMs) || waitMs < 0) return err('lock wait must be a finite non-negative number');
  const token = `${process.pid}-${Math.random().toString(36).slice(2)}\n`;
  let isTold = false;
  const got = attempt(() => {
    const start = Date.now();
    for (;;) {
      try {
        fs.writeFileSync(lock, token, { flag: 'wx' });
        return;
      } catch (e) {
        if (!['EEXIST', 'EPERM', 'EACCES'].includes(e.code)) throw e;
        if (reclaimStaleLock(lock)) continue;
        const owner = () => OWNER_RE.exec(attempt(() => fs.readFileSync(lock, 'utf8')).value ?? '')?.[1] ?? null;
        if (Date.now() - start >= waitMs) throw new Error(opts.busy?.(owner()) ?? `another writer holds ${lock}; try again, or delete the file if no plan command is running`);
        if (!isTold && Date.now() - start >= LOCK_NEWS_MS) {
          isTold = true;
          const pid = owner();
          opts.progress?.(`waiting: ${pid ? `process ${pid}` : 'another process'} holds the plan`);
        }
        sleep(15 + Math.floor(Math.random() * 25));
      }
    }
  });
  if (!got.ok) return got;
  const release = () => {
    try {
      if (fs.readFileSync(lock, 'utf8') === token) whenFree(() => fs.unlinkSync(lock));
    } catch {
      /* already gone or not ours */
    }
  };
  process.once('exit', release);
  try {
    const r = fn(token);
    return r && typeof r === 'object' && 'ok' in r ? r : ok(r);
  } catch (e) {
    return err(e instanceof Error ? e.message : String(e));
  } finally {
    process.removeListener('exit', release);
    release();
  }
}

const onDisk = (dir) => {
  const p = planPaths(dir);
  return { hasPlan: () => fs.existsSync(p.plan), plan: () => fs.readFileSync(p.plan), nodeNames: () => fs.readdirSync(p.nodes), node: (f) => fs.readFileSync(path.join(p.nodes, f)) };
};
const parseJson = (bytes) => JSON.parse(bytes.toString('utf8').replace(/^\p{Cf}/u, ''));

/**
 * Read a plan directory without judging it: { plan, nodes: [node], problems: [{ code, message }], revisions: Map<id, rev> }.
 * An unreadable plan.json is an error; every other fault (bad node file, duplicate ID, wrong file name) is a problem.
 * onUnreadable is called for each file that is missing, blocked or no JSON: without the lock, that may be a passing state.
 * source replaces the files on disk, to judge a plan before it is written: { hasPlan, plan, nodeNames, node(file) }.
 */
export function readPlanDir(dir, { onUnreadable = () => {}, source = onDisk(dir) } = {}) {
  const p = planPaths(dir);
  if (!source.hasPlan()) onUnreadable();
  if (!source.hasPlan()) return err(`no plan in ${dir} (run: plan.mjs init --plan ${dir})`);
  const problems = [];
  const bad = (code, message) => problems.push({ code, message });
  let plan;
  try {
    plan = parseJson(source.plan());
  } catch (e) {
    onUnreadable();
    return err(`plan.json is not readable: ${e.message}`);
  }
  if (plan === null || typeof plan !== 'object' || Array.isArray(plan)) return err('plan.json must hold an object');
  const planProblems = validatePlanDoc(plan, { allowMalformed: true });
  for (const m of planProblems) bad('schema', `plan.json: ${m}`);
  const badRequirements = (id, items = []) => {
    items.forEach((item, offset) => {
      for (const field of malformedRequirements(item, ID_RE)) bad('malformed-requirement', `${id} check ${offset + 1}: malformed ${field}`);
    });
  };
  if (!planProblems.length && requirementsOn(plan)) {
    for (const gate of plan.gates) badRequirements(`gate ${gate.id}`, gate.acceptance);
  }
  let names = [];
  try {
    names = source.nodeNames().filter((f) => f.endsWith('.json')).sort();
  } catch (e) {
    onUnreadable();
    if (e.code !== 'ENOENT') return err(`cannot read ${p.nodes}: ${e.message}`);
  }
  const files = new Map();
  const nodes = [];
  const revisions = new Map();
  for (const f of names) {
    let raw;
    let bytes;
    try {
      bytes = source.node(f);
      raw = parseJson(bytes);
    } catch (e) {
      onUnreadable();
      bad('schema', `nodes/${f}: not valid JSON (${e.message})`);
      continue;
    }
    const msgs = validateNode(raw, plan.schema, { allowMalformed: true });
    msgs.forEach((m) => bad('schema', `nodes/${f}: ${m}`));
    if (msgs.length) continue;
    if (f !== `${slug(raw.id)}.json`) bad('schema', `nodes/${f}: the file name does not match id ${raw.id} (expected ${slug(raw.id)}.json)`);
    if (files.has(raw.id)) {
      bad('duplicate-id', `duplicate id ${raw.id} in nodes/${files.get(raw.id)} and nodes/${f}`);
      continue;
    }
    if (requirementsOn(plan)) badRequirements(raw.id, raw.acceptance);
    files.set(raw.id, f);
    nodes.push(renameNodeRepos(raw));
    revisions.set(raw.id, nodeRevision(bytes));
  }
  return ok({ plan: renamePlanRepos(plan), nodes, problems, revisions });
}

/** Load a plan that must be sound: { plan, nodes: Map<id, node>, revisions: Map<id, rev> }. Any problem is an error pointing at check. */
export function loadPlan(dir, { forScheduling = false, ...options } = {}) {
  const read = readPlanDir(dir, options);
  if (!read.ok) return read;
  const { plan, nodes, problems, revisions } = read.value;
  const fatal = forScheduling ? problems.filter(({ code }) => code !== 'malformed-requirement') : problems;
  if (fatal.length) return err(`the plan has ${fatal.length} problem(s); run check. First: ${fatal[0].message}`);
  return ok({ plan, nodes: new Map(nodes.map((n) => [n.id, n])), revisions });
}

/** One node from its own file: { node, revision }, or null when the file is missing, unsound or holds another ID. */
export function readNodeFile(dir, id, { allowMalformed = false } = {}) {
  const read = attempt(() => whenFree(() => fs.readFileSync(nodeFile(dir, id))));
  const raw = read.ok ? attempt(() => parseJson(read.value)) : read;
  if (!raw.ok || validateNode(raw.value, FOREST_SCHEMA_VERSION, { allowMalformed }).length || raw.value.id !== id) return null;
  return { node: renameNodeRepos(raw.value), revision: nodeRevision(read.value) };
}

/** plan.json alone, or null when it is missing or unsound. */
export function readPlanDoc(dir, { allowMalformed = false } = {}) {
  const read = attempt(() => parseJson(whenFree(() => fs.readFileSync(planPaths(dir).plan))));
  return read.ok && validatePlanDoc(read.value, { allowMalformed }).length === 0 ? renamePlanRepos(read.value) : null;
}

export const cloneState = (s) => ({ plan: structuredClone(s.plan), nodes: new Map([...s.nodes].map(([k, v]) => [k, structuredClone(v)])) });

function preservesMalformedChecks(before, after) {
  return Array.isArray(after) && after.every((item, index) =>
    !item || typeof item !== 'object' || malformedRequirements(item, ID_RE).length === 0 || stringify(before?.[index]) === stringify(item));
}

/**
 * Write the difference between two states: changed and new node files, deleted node files and plan.json.
 * The states may hold only some nodes. A claim may retain malformed declarations only in unchanged records. A check
 * repair may retain unchanged malformed sibling items. Any new or modified declaration must be valid.
 */
export function saveState(dir, before, after, io, mode, write = (changes) => commitChanges(changes, io, dir)) {
  const allowMalformed = ['claim', 'repair-acceptance'].includes(mode) && stringify(before.plan.gates) === stringify(after.plan.gates);
  const planMsgs = validatePlanDoc(after.plan, { allowMalformed });
  if (planMsgs.length) return err(`plan.json would be invalid: ${planMsgs[0]}`);
  const slugs = new Map();
  const changes = [];
  const written = [];
  for (const [id, raw] of after.nodes) {
    const node = normalizeNode(raw);
    const old = before.nodes.get(id);
    const text = stringify(node);
    const changed = !old || stringify(normalizeNode(old)) !== text;
    const allowMalformed = (mode === 'claim' && !changed) ||
      (mode === 'repair-acceptance' && preservesMalformedChecks(old?.acceptance, node.acceptance));
    const msgs = validateNode(node, after.plan.schema, { allowMalformed });
    if (msgs.length) return err(`${id}: ${msgs[0]}`);
    if (node.id !== id) return err(`${id}: the node holds a different id (${node.id})`);
    const s = slug(id);
    if (slugs.has(s)) return err(`${id} and ${slugs.get(s)} would share the file nodes/${s}.json; choose another id`);
    slugs.set(s, id);
    if (changed) {
      changes.push({ file: nodeFile(dir, id), content: text });
      written.push(id);
    }
  }
  for (const id of before.nodes.keys()) if (!after.nodes.has(id)) changes.push({ file: nodeFile(dir, id), content: null });
  const planText = stringify(after.plan);
  if (stringify(before.plan) !== planText) changes.push({ file: planPaths(dir).plan, content: planText });
  const saved = write(changes);
  return saved.ok ? ok({ written }) : saved;
}

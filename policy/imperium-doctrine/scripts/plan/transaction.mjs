// Changes of several files that survive the death of the process. The order is: temporary files, then .plan.txn.json with
// the hash of every file before and after, then the renames and deletes, then the removal of .plan.txn.json. Whoever finds
// that file compares the hashes and either undoes the change, finishes it, or stops because somebody edited a file since.
// The format is frozen in FORMATS.md. Every function returns a Result and none throws.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { attempt, err, ok } from './result.mjs';

export const TXN_FILE = '.plan.txn.json';
/** Exit code when an unfinished change cannot be repaired without risking somebody's edit. */
export const UNCLEAR_EXIT = 8;
const FORMAT = 1;
const BUSY_WAIT_MS = 2000;
// Windows refuses to replace or delete a file while another process has it open (a reader, a virus scanner).
const BUSY = new Set(['EPERM', 'EACCES', 'EBUSY']);

export function sleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

/** True when pid names a process that is no longer running. A pid that cannot name a process is not treated as gone. */
export function pidGone(pid) {
  if (!Number.isInteger(pid) || pid <= 0 || pid > 0x7fffffff) return false;
  try {
    process.kill(pid, 0);
    return false;
  } catch (e) {
    return e.code === 'ESRCH';
  }
}

/** Run a file action, repeating a refusal that another process's open handle causes, for at most BUSY_WAIT_MS. */
export function whenFree(action) {
  const deadline = Date.now() + BUSY_WAIT_MS;
  for (;;) {
    try {
      return action();
    } catch (e) {
      if (!BUSY.has(e.code) || Date.now() >= deadline) throw e;
      sleep(5 + Math.floor(Math.random() * 20));
    }
  }
}

const REAL_IO = {
  writeFileSync: fs.writeFileSync,
  renameSync: fs.renameSync,
  unlinkSync: fs.unlinkSync,
  mkdirSync: fs.mkdirSync,
};
const hashOf = (bytes) => createHash('sha256').update(bytes).digest('hex');
const drop = (file) => attempt(() => fs.unlinkSync(file));

/** The bytes of a file, or null when it is missing. Any other failure throws, or a rollback would delete the file. */
function contentOf(file) {
  try {
    return whenFree(() => fs.readFileSync(file));
  } catch (e) {
    if (e.code === 'ENOENT') return null;
    throw e;
  }
}

/** Put .plan.txn.json in place by rename, so that nobody ever sees half of it. */
function announce(dir, steps) {
  const file = path.join(dir, TXN_FILE);
  const temp = `${file}.${process.pid}.0.tmp`;
  const relative = (f) => path.relative(dir, f).split(path.sep).join('/');
  const files = steps.map((s) => ({
    path: relative(s.file), temp: s.temp === null ? null : relative(s.temp),
    before: s.before === null ? null : hashOf(s.before), after: s.content === null ? null : hashOf(s.content),
  }));
  fs.writeFileSync(temp, `${JSON.stringify({ format: FORMAT, files }, null, 2)}\n`);
  whenFree(() => fs.renameSync(temp, file));
}

/** Put the originals back, each through a temporary file and a rename. Returns the files that could not be restored. */
function rollback(done, io) {
  const stuck = [];
  for (const [i, s] of [...done].reverse().entries()) {
    try {
      if (s.before === null) {
        whenFree(() => io.unlinkSync(s.file));
        continue;
      }
      const temp = `${s.file}.${process.pid}.${i}.undo.tmp`;
      io.writeFileSync(temp, s.before);
      whenFree(() => io.renameSync(temp, s.file));
    } catch {
      // Left in place: an .undo.tmp file then holds the original.
      stuck.push(s.file);
    }
  }
  return stuck;
}

/**
 * Apply file changes all or nothing. changes: [{ file, content }] where content is the new text, or null to delete.
 * Every new file is first written to a temporary file next to it; only when all exist are they renamed into place and the
 * deletions made. A failure at any step restores the originals.
 * io: the fs functions used for the changes (tests inject failures), and optionally onStep(name), called after each step.
 * planDir: the plan folder when these are plan files; a change of two or more is then also safe against a killed process.
 */
export function commitChanges(changes, io = REAL_IO, planDir = null) {
  const step = io.onStep ?? (() => {});
  const isTransaction = planDir !== null && changes.length > 1;
  const ordered = [...changes.filter((c) => c.content !== null), ...changes.filter((c) => c.content === null)];
  const steps = ordered.map((c, i) => ({ ...c, temp: c.content === null ? null : `${c.file}.${process.pid}.${i}.tmp` }));
  const dropTemps = () => steps.forEach((s) => s.temp && drop(s.temp));
  const done = [];
  let isAnnounced = false;
  try {
    for (const s of steps.filter((x) => x.temp)) {
      io.mkdirSync(path.dirname(s.file), { recursive: true });
      io.writeFileSync(s.temp, s.content);
      step('temp');
    }
    for (const s of steps) s.before = contentOf(s.file);
    if (isTransaction) {
      announce(planDir, steps);
      isAnnounced = true;
      step('transaction');
    }
    for (const s of steps) {
      whenFree(() => (s.temp ? io.renameSync(s.temp, s.file) : io.unlinkSync(s.file)));
      done.push(s);
      step('change');
    }
    // Everything is in place now, so a failure here must not undo it: the next command only has to clean up.
    if (isAnnounced) attempt(() => whenFree(() => fs.unlinkSync(path.join(planDir, TXN_FILE))));
  } catch (e) {
    const why = e instanceof Error ? e.message : String(e);
    const stuck = rollback(done, io);
    if (stuck.length === 0) {
      if (isAnnounced) attempt(() => whenFree(() => fs.unlinkSync(path.join(planDir, TXN_FILE))));
      dropTemps();
      return err(`write failed, nothing was changed: ${why}`);
    }
    // With a transaction the unused temporary files stay, because the repair may need them.
    if (!isAnnounced) dropTemps();
    const next = isAnnounced ? ' The next command undoes or finishes this change; look at the plan before you try again.' : '';
    return err(`write failed and could not be undone for ${stuck.join(', ')} (originals are beside them as .undo.tmp): ${why}.${next}`);
  }
  dropTemps();
  return ok(changes.length);
}

const PLAN_FILE = '(?:plan\\.json|nodes/[a-z0-9._-]+\\.json)';
const PATH_RE = new RegExp(`^${PLAN_FILE}$`);
const HASH_RE = /^[0-9a-f]{64}$/;
const isEntry = (f) => f !== null && typeof f === 'object' && typeof f.path === 'string' && PATH_RE.test(f.path)
  && [f.before, f.after].every((h) => h === null || (typeof h === 'string' && HASH_RE.test(h)))
  && (f.after === null ? f.temp === null : typeof f.temp === 'string' && f.temp.startsWith(`${f.path}.`) && /^\d+\.\d+\.tmp$/.test(f.temp.slice(f.path.length + 1)));

export const hasTransaction = (dir) => Boolean(attempt(() => fs.lstatSync(path.join(dir, TXN_FILE), { throwIfNoEntry: false })).value);

/**
 * What an unfinished change left: { files: [{ path, temp, before, after, state }], verdict } where state is before, after or
 * other, and verdict is undo, finish, clean or unclear. An unreadable transaction is an error.
 */
export function inspectTransaction(dir) {
  const read = attempt(() => JSON.parse(whenFree(() => fs.readFileSync(path.join(dir, TXN_FILE), 'utf8'))));
  if (!read.ok) return err('it cannot be read');
  const txn = read.value;
  if (txn?.format !== FORMAT) return err(`its format is ${JSON.stringify(txn?.format)?.slice(0, 20)}, and this version knows only ${FORMAT}`);
  if (!Array.isArray(txn.files) || txn.files.length === 0 || !txn.files.every(isEntry)) return err('it names something that is not a plan file');
  return attempt(() => {
    const hashAt = (relative) => {
      const bytes = contentOf(path.join(dir, relative));
      return bytes === null ? null : hashOf(bytes);
    };
    const files = txn.files.map((f) => {
      const now = hashAt(f.path);
      const state = now === f.after ? 'after' : now === f.before ? 'before' : 'other';
      return { ...f, state, isReady: state !== 'before' || f.temp === null || hashAt(f.temp) === f.after };
    });
    const all = (state) => files.every((f) => f.state === state);
    const verdict = all('before') ? 'undo' : all('after') ? 'clean' : files.every((f) => f.state !== 'other' && f.isReady) ? 'finish' : 'unclear';
    return { files, verdict };
  });
}

/** Remove the temporary files of a transaction, its own file last. */
function closeTransaction(dir, files) {
  const names = attempt(() => fs.readdirSync(path.join(dir, 'nodes')).map((n) => `nodes/${n}`)).value ?? [];
  const undo = files.flatMap((f) => [...names, ...(attempt(() => fs.readdirSync(dir)).value ?? [])].filter((n) => n.startsWith(`${f.path}.`) && /^\d+\.\d+\.undo\.tmp$/.test(n.slice(f.path.length + 1))));
  for (const name of [...files.map((f) => f.temp).filter(Boolean), ...undo]) drop(path.join(dir, name));
  whenFree(() => fs.unlinkSync(path.join(dir, TXN_FILE)));
}

const unclear = (dir, why, files) => ({
  ...err(`${path.join(dir, TXN_FILE)} exists: a change was interrupted and cannot be repaired by itself, because ${why}. Nothing was changed. See the command repair.`),
  exit: UNCLEAR_EXIT, data: { code: 'unfinished-change', files },
});

/** Under the lock: bring an unfinished change to an end. Returns a note about it, or an error with exit code 8. */
export function repairTransaction(dir) {
  const seen = inspectTransaction(dir);
  if (!seen.ok) return unclear(dir, seen.error, []);
  const { files, verdict } = seen.value;
  if (verdict === 'unclear') {
    const odd = files.filter((f) => f.state === 'other' || !f.isReady).map((f) => f.path);
    return unclear(dir, `${odd.join(', ')} changed since, or a part of the change is missing`, odd);
  }
  const ended = attempt(() => {
    if (verdict === 'finish') {
      for (const f of files.filter((x) => x.state === 'before')) {
        const file = path.join(dir, f.path);
        whenFree(() => (f.temp ? fs.renameSync(path.join(dir, f.temp), file) : fs.unlinkSync(file)));
      }
    }
    closeTransaction(dir, files);
  });
  if (!ended.ok) return err(`an interrupted change could not be repaired yet, try again: ${ended.error}`);
  return ok(verdict === 'undo' ? 'undid a change that another process did not finish' : `finished a change that another process began (${files.map((f) => f.path).join(', ')})`);
}

/** Under the lock, on request: keep the files as they are and forget the unfinished change. */
export function forgetTransaction(dir) {
  const seen = inspectTransaction(dir);
  return attempt(() => closeTransaction(dir, seen.ok ? seen.value.files : []));
}

/** Under the lock: remove temporary plan files whose process has ended. An .undo.tmp file may hold an original and stays. */
export function sweepTemps(dir) {
  const TEMP_RE = new RegExp(`^(?:${PLAN_FILE}|\\.plan\\.txn\\.json)\\.(\\d+)\\.\\d+\\.tmp$`);
  for (const [folder, prefix] of [[dir, ''], [path.join(dir, 'nodes'), 'nodes/']]) {
    for (const name of attempt(() => fs.readdirSync(folder)).value ?? []) {
      const m = name.endsWith('.tmp') ? TEMP_RE.exec(prefix + name) : null;
      if (m && pidGone(Number(m[1]))) drop(path.join(folder, name));
    }
  }
}

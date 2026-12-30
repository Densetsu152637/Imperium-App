#!/usr/bin/env node
// List, and with --delete remove, the build folders agents made outside their worktrees, once the branch is merged.
//   node build-folders.mjs --checkout <any checkout> [--worktree <path being retired> ...] [--delete]
//   node build-folders.mjs --record <folder> --checkout <worktree> --session <id>
// Options: --integration <ref> (default <remote>/HEAD, else <remote>/main), --remote <name> (default origin),
//          --hardware-root <dir> (default ~/.claude/hardware-lock), --storage <file> (default local-paths/storage.md, the
//          list of shared caches and the build root; without a build root everything is only listed).
// Prints one JSON record per folder with the reason a folder is kept. Exit 0: done; 1: a deletion stopped part way;
// 2: usage, Git or record error, before the first folder. A folder that cannot be judged is kept with the error.
// Rules: skills/worktrees/SKILL.md, Safe cleanup, step 7.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { judge, leaseText, processText, readStorage, sharedFolders, sharedWith, useReason } from './build-folders/checks.mjs';
import { sameTree, walk } from './build-folders/layout.mjs';
import { forgetNames, forgetOpen } from './hooks/lib/build-note.mjs';
import { ended, isOwn, keyOf, readRecords, record, recordsDir, removed, saveRecord, treeOf } from './hooks/lib/build-record.mjs';
import { isMain } from './lib/helpers.mjs';
import { runCommand } from './retire.mjs';
import { listWorktrees } from './retire/inspect.mjs';

const OPTIONS = {
  checkout: { type: 'string' }, worktree: { type: 'string', multiple: true }, delete: { type: 'boolean' },
  integration: { type: 'string' }, remote: { type: 'string' }, 'hardware-root': { type: 'string' },
  storage: { type: 'string' }, record: { type: 'string' }, session: { type: 'string' },
};
/** Delete a folder without following a link: a link is removed, never what it points to. */
function removeTree(dir) {
  const last = (e) => Number(e.name === 'CACHEDIR.TAG'); // the marker goes last: the next run asks for it again
  for (const e of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => last(a) - last(b))) {
    const p = path.join(dir, e.name);
    if (e.isDirectory() && !e.isSymbolicLink()) removeTree(p);
    else fs.unlinkSync(p);
  }
  fs.rmdirSync(dir);
}

/** Put a folder that was moved aside back; returns why it could not go back, or null. A folder in its place is never replaced. */
function putBack(rec, aside) {
  if (fs.lstatSync(rec.dir, { throwIfNoEntry: false })) return `it lies at ${aside}, because its place is taken`;
  try {
    fs.renameSync(aside, rec.dir);
    return null;
  } catch (e) {
    return `it lies at ${aside}, because it could not be moved back (${e.code})`;
  }
}

/** A record without what a deletion writes into it: any other difference is a command that used the folder. */
const uses = ({ aside, deleting, ...rec }) => JSON.stringify(rec);

/**
 * Why the folder must stay after all, or null, asked when it lies `aside` and nothing can reach it by its name. The
 * content comes last: whoever still had a file open is seen by the processes, and what was written before is seen here.
 */
function changedMeanwhile(rec, aside, tree, env, ctx) {
  if (!rec.partial) {
    if (!isOwn(rec, aside)) return 'replaced by another folder just now';
    // A command that named the folder while it was judged left its record before it ran.
    const records = readRecords(env);
    const late = sharedWith(rec, records, ctx);
    if (late) return late;
    const now = records.find((r) => r.file === rec.file);
    if (!now || uses(now) !== uses(rec)) return 'a command used it while it was being judged';
    const used = ctx.refuses ? null : useReason(rec, ctx);
    if (used) return used;
  }
  return sameTree(tree, walk(aside)) ? null : 'it changed while it was being judged';
}

/**
 * Move the folder aside, check again, then delete it. Windows refuses the move while any file or current folder inside
 * is in use (`ctx.refuses`), and after the move no new build can write into what is being deleted. The record names the
 * new place before the move, and only after the last check that the deletion began: the next run goes on with a deletion,
 * and puts back a folder that was only moved. When the folder stays or goes back, that place does not exist, and the
 * record reads as before (settled in build-record.mjs).
 */
function remove(rec, { bytes, tree }, env, ctx) {
  const log = (event, extra) => fs.appendFileSync(path.join(recordsDir(env), 'deleted.jsonl'),
    `${JSON.stringify({ at: new Date().toISOString(), event, path: rec.dir, bytes, worktree: rec.worktree, branch: rec.branch, session: rec.session, ...extra })}\n`);
  const aside = rec.partial ? rec.dir : `${rec.dir}.deleting-${Date.now()}`;
  log('deleting', { aside });
  if (!rec.partial) {
    // Writing the record again must not lose the run of a command that began since it was read.
    const now = readRecords(env).find((r) => r.file === rec.file);
    if (!now || uses(now) !== uses(rec)) return { status: 'kept', reason: 'a command used it while it was being judged' };
    saveRecord({ ...rec, aside });
    try {
      fs.renameSync(rec.dir, aside);
    } catch (e) {
      log('kept', { error: e.code });
      return { status: 'kept', reason: `in use or locked (${e.code})` };
    }
  }
  let reason;
  try {
    reason = changedMeanwhile(rec, aside, tree, env, ctx);
    if (!reason && !rec.partial) saveRecord({ ...rec, aside, deleting: true });
  } catch (e) {
    reason = `it could not be checked again (${e.code ?? e.message})`;
  }
  if (reason) {
    const stays = rec.partial ? null : putBack(rec, aside);
    log('kept', { reason, ...(stays && { left: aside }) });
    return { status: 'kept', reason: stays ? `${reason}; ${stays}` : reason };
  }
  try {
    removeTree(aside);
  } catch (e) {
    log('partly deleted', { error: e.code, left: aside });
    return { status: 'partly deleted', reason: `${e.code}: ${e.path ?? aside}`, left: aside };
  }
  try {
    fs.rmSync(rec.file, { force: true });
    log('deleted');
  } catch (e) {
    return { status: 'deleted', bytes, reason: `its record could not be updated (${e.code})` };
  }
  return { status: 'deleted', bytes };
}

/** Record the use of a folder by a tool or host the command guard does not see. Nothing then shows who made it: it is only listed. */
function recordUse(v, env) {
  if (!v.session) return { code: 2, out: 'error: --record needs --session <id>' };
  const rec = record({ dir: path.resolve(v.record), source: path.resolve(v.checkout), session: v.session }, env);
  return { code: 0, out: rec ? JSON.stringify(rec, null, 2) : 'no record needed: the folder is inside its own worktree' };
}

function context(v, env, run, storage) {
  const listed = readStorage(v.storage ?? storage);
  if (listed.stop && (v.delete || (v.storage && !fs.existsSync(v.storage)))) return { ok: false, error: listed.stop };
  const list = listWorktrees(run, v.checkout);
  if (!list.ok) return list;
  const repo = list.value.find((w) => w.primary).path;
  const remote = v.remote ?? 'origin';
  const head = run('git', ['symbolic-ref', '--short', `refs/remotes/${remote}/HEAD`], { cwd: repo });
  const integration = v.integration ?? (head.ok && head.out ? head.out : `${remote}/main`);
  const hardware = v['hardware-root'] ?? path.join(os.homedir(), '.claude', 'hardware-lock');
  if (v['hardware-root'] && !fs.existsSync(hardware)) return { ok: false, error: `--hardware-root ${hardware} does not exist` };
  return { ok: true, value: {
    env, run, repo, integration, base: integration.startsWith(`${remote}/`) ? integration.slice(remote.length + 1) : integration, worktrees: list.value, shared: sharedFolders(env, listed.lists), storage: listed.state,
    fresh: !integration.startsWith(`${remote}/`) || run('git', ['fetch', remote], { cwd: repo }).ok,
    retiring: new Set((v.worktree ?? []).map(keyOf)),
    hardware, leases: () => leaseText(hardware), processes: () => processText(run),
  } };
}

/** Run the CLI; returns { code, out }. `refuses`: a rename here fails while a file in the folder is open. */
export function main(argv, { env = process.env, run = runCommand, storage, refuses = process.platform === 'win32' } = {}) {
  try {
    const v = parseArgs({ args: argv, options: OPTIONS, strict: true, allowPositionals: false }).values;
    if (!v.checkout) return { code: 2, out: 'error: give --checkout <dir>' };
    if (v.record) return recordUse(v, env);
    const all = readRecords(env);
    const made = context(v, env, run, storage);
    if (!made.ok) return { code: 2, out: `error: ${made.error}` };
    const repo = keyOf(treeOf(made.value.repo)?.repo ?? made.value.repo);
    const ctx = { ...made.value, repoKey: repo, refuses };
    const asked = (r) => (ctx.retiring.size ? r.worktree && ctx.retiring.has(keyOf(r.worktree)) : !r.repo || keyOf(r.repo) === repo);
    const seen = new Set();
    const folders = [];
    const drop = (rec) => {
      if (!v.delete) return;
      try { fs.rmSync(rec.file, { force: true }); } catch { /* locked: the next run drops it */ }
    };
    const one = (rec) => {
      // Nothing builds there any more: a folder somebody makes under this name later is not the agent's.
      if (!fs.lstatSync(rec.dir, { throwIfNoEntry: false })) { if (removed(rec)) drop(rec); return { status: 'gone' }; }
      const verdict = judge(rec, readRecords(env), ctx);
      if (verdict.reason) return { status: 'kept', reason: verdict.reason };
      return v.delete ? remove(rec, verdict, env, ctx) : { status: 'would delete', bytes: verdict.bytes };
    };
    if (v.delete) forgetNames(env); // so that the list does not keep the names of deleted records
    if (v.delete) forgetOpen(env);
    all.filter((r) => ended(r) || (r.unknown && !r.worktree && !all.some((f) => !f.unknown && f.at <= r.at))).forEach(drop);
    // A folder that lies aside comes first, and each one counts: it goes back before another record of its place is judged.
    const last = (r) => Number(!r.aside);
    for (const found of all.filter((r) => !r.unknown && asked(r)).sort((a, b) => last(a) - last(b))) {
      if (!found.aside && seen.has(found.key)) continue;
      if (!found.deleting) seen.add(found.key); // the rest of a deletion says nothing about what lies in its place now
      let rec = found;
      let result;
      try {
        // A deletion that ended early goes on where it left off; a folder that was only moved goes back and is judged anew.
        let moved = null;
        if (rec.deleting) rec = { ...rec, dir: rec.aside, key: keyOf(rec.aside), was: rec.key, partial: true };
        else if (rec.aside) {
          moved = v.delete ? putBack(rec, rec.aside) : `an interrupted run moved it to ${rec.aside}; the next one with --delete puts it back`;
          rec = { ...rec, aside: undefined };
        }
        result = moved ? { status: 'kept', reason: moved } : one(rec);
      } catch (e) {
        result = { status: 'kept', reason: `it could not be checked (${e.code ?? e.message})` };
      }
      folders.push({ path: rec.dir, worktree: rec.worktree, branch: rec.branch, session: rec.session, ...result });
    }
    const leases = fs.existsSync(ctx.hardware) ? 'checked' : `not checked: ${ctx.hardware} does not exist`;
    const bytesFreed = folders.filter((f) => f.status === 'deleted').reduce((n, f) => n + f.bytes, 0);
    return { code: folders.some((f) => f.status === 'partly deleted') ? 1 : 0, out: JSON.stringify({ integration: ctx.integration, storage: ctx.storage, leases, folders, bytesFreed }, null, 2) };
  } catch (e) {
    return { code: 2, out: `error: ${e.message}` };
  }
}

if (isMain(import.meta.url)) {
  const r = main(process.argv.slice(2));
  process.stdout.write(`${r.out}\n`);
  process.exitCode = r.code;
}

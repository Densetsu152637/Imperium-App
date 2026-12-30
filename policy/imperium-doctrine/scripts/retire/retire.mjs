// The worktree retire step: remove a worktree whose work is safe elsewhere, with its
// build output, then delete its branch, and record what went and the space freed. It never removes the primary
// checkout, a locked worktree, the caller's own working directory, or a worktree holding anything but build output,
// and it never forces a removal. git runs from the primary checkout, never from inside the worktree.
import fs from 'node:fs';
import path from 'node:path';
import { classifyStatus, isInside, listWorktrees, fetchedRefs, mergedPrHead, proveSafe, samePath, shownMerged } from './inspect.mjs';
import { realPath } from '../lib/real-path.mjs';

const BUSY_RE = /permission denied|device or resource busy|being used by another process|resource temporarily unavailable/i;

/** Bytes under a path, not following links; best effort (unreadable entries count 0). */
export function sizeOf(p) {
  let total = 0;
  const stack = [p];
  while (stack.length) {
    const cur = stack.pop();
    let st;
    try { st = fs.lstatSync(cur); } catch { continue; }
    if (st.isDirectory()) {
      let names = [];
      try { names = fs.readdirSync(cur); } catch { names = []; }
      for (const n of names) stack.push(path.join(cur, n));
    } else {
      total += st.size;
    }
  }
  return total;
}

/** The junctions and symbolic links under a path, relative to it and never followed. */
function linksUnder(root, inside = '') {
  let entries = [];
  try { entries = fs.readdirSync(path.join(root, inside), { withFileTypes: true }); } catch { return []; }
  return entries.flatMap((e) => {
    const rel = inside ? `${inside}/${e.name}` : e.name;
    if (e.isSymbolicLink()) return [rel];
    return e.isDirectory() ? linksUnder(root, rel) : [];
  });
}

/** Why a worktree may not be retired before looking at its files, or null. */
function excluded(wt, opts) {
  if (wt.primary) return 'primary checkout';
  if (wt.locked) return 'locked';
  if (!wt.head) return 'no HEAD';
  if (!fs.existsSync(wt.path)) return 'missing directory (prune it with git worktree prune --dry-run first)';
  if (isInside(realPath(opts.cwd), realPath(wt.path))) return 'the current directory is inside it; run the retire step from outside the worktree';
  if (opts.keep?.some((p) => isInside(realPath(p), realPath(wt.path)))) return 'the caller is working in it';
  return null;
}

/**
 * Delete the branch after its worktree is gone: -d, then -D only when its commits are shown to be elsewhere: a head
 * the merge train saw merged, a tracking ref of the fetched remote, or a merged PR gh reports. A head the caller only claims
 * was merged (--merged-head) is not enough, nor is a branch that moved since the worktree was listed.
 */
function deleteBranch(run, wt, opts, proof) {
  if (!wt.branch) return { deleted: false, note: 'detached HEAD' };
  const cwd = opts.repo;
  // -d takes the branch's upstream as proof, so an upstream on a remote not fetched here must not decide, unless the
  // head is in the integration ref anyway.
  const upstream = run('git', ['rev-parse', '--symbolic-full-name', `${wt.branch}@{upstream}`], { cwd });
  const unfetched = upstream.ok && upstream.out.startsWith('refs/remotes/') &&
    !(opts.remoteFresh && upstream.out.startsWith(`refs/remotes/${opts.remote ?? 'origin'}/`));
  const trusted = !unfetched || proof.startsWith('head is in ');
  if (trusted && run('git', ['branch', '-d', wt.branch], { cwd }).ok) return { deleted: true, note: '-d' };
  const kept = { deleted: false, note: 'kept: git branch -d refused' };
  if (!/merged PR|pushed/.test(proof)) return kept;
  const tip = run('git', ['rev-parse', `refs/heads/${wt.branch}`], { cwd });
  if (!tip.ok || tip.out.trim() !== wt.head) return { deleted: false, note: 'kept: the branch moved' };
  if (!opts.confirmedHeads?.has(wt.head) && !fetchedRefs(run, wt.head, opts).length && !mergedPrHead(run, wt, opts)) {
    return { deleted: false, note: 'kept: its commits are not shown to be on a remote or merged' };
  }
  if (run('git', ['branch', '-D', wt.branch], { cwd }).ok) return { deleted: true, note: `-D (${proof}; head ${wt.head})` };
  return kept;
}

/** Judge one worktree; with opts.dryRun false, retire it. Returns its record. */
export function retireWorktree(run, wt, opts) {
  const base = { path: wt.path, branch: wt.branch, head: wt.head };
  const why = excluded(wt, opts);
  if (why) return { ...base, status: wt.primary ? 'excluded' : 'retained', reason: why };
  const st = run('git', ['status', '--porcelain', '--untracked-files=all', '--ignored'], { cwd: wt.path });
  if (!st.ok) return { ...base, status: 'retained', reason: `git status failed: ${st.out.split('\n')[0]}` };
  const files = classifyStatus(st.out);
  if (files.other.length) return { ...base, status: 'retained', reason: `uncommitted or untracked work: ${files.other.slice(0, 5).join('; ')}` };
  const proof = proveSafe(run, wt, opts);
  if (!proof.ok) return { ...base, status: 'retained', reason: proof.error };
  if (opts.sweep && !opts.includeUnmerged && !shownMerged(run, wt, opts)) {
    return { ...base, status: 'retained', reason: `not shown as merged, only safe to remove (${proof.value}); --include-unmerged removes it` };
  }
  const bytes = sizeOf(wt.path);
  const record = { ...base, proof: proof.value, buildOutput: files.build, bytes };
  if (opts.dryRun) return { ...record, status: 'would retire' };
  const rm = run('git', ['worktree', 'remove', wt.path], { cwd: opts.repo });
  if (!rm.ok) {
    const hint = BUSY_RE.test(rm.out) ? ' (a process or shell has its directory inside the worktree; close it and run the step from outside)' : '';
    return { ...record, status: 'retained', reason: `git worktree remove refused: ${rm.out.split('\n')[0]}${hint}` };
  }
  const br = deleteBranch(run, wt, opts, proof.value);
  // Git can leave a folder holding links behind and still succeed. It is reported, not deleted: a tool that follows
  // links would delete what they point to.
  const leftBehind = fs.existsSync(wt.path) ? { leftBehind: { path: wt.path, links: linksUnder(wt.path).sort() } } : {};
  return { ...record, status: 'retired', branchDeleted: br.deleted, branchNote: br.note, ...leftBehind };
}

/** Fetch with --prune so remote-tracking refs are current; a failure means pushed-ness is not used as proof. */
function fetchFresh(run, repo, remote) {
  return run('git', ['fetch', '--prune', remote], { cwd: repo }).ok;
}

/**
 * Retire worktrees of the repository containing opts.checkout. opts.paths limits it to those paths; opts.onlyHeads to
 * worktrees whose head is one of those SHAs. Returns { ok, value: { records, bytesFreed } } or an error.
 */
export function retire(run, opts) {
  const list = listWorktrees(run, opts.checkout);
  if (!list.ok) return list;
  const primary = list.value.find((w) => w.primary);
  const repo = primary.path;
  const remoteFresh = opts.fetch === false ? false : fetchFresh(run, repo, opts.remote ?? 'origin');
  const full = { ...opts, repo, remoteFresh, cwd: opts.cwd ?? process.cwd() };
  const picked = list.value.filter((w) =>
    (!opts.paths || opts.paths.some((p) => samePath(p, w.path))) && (!opts.onlyHeads || opts.onlyHeads.has(w.head)));
  const missing = (opts.paths ?? []).filter((p) => !list.value.some((w) => samePath(p, w.path)));
  const records = [
    ...picked.map((w) => retireWorktree(run, w, full)),
    ...missing.map((p) => ({ path: p, status: 'retained', reason: 'not a worktree of this repository' })),
  ];
  const bytesFreed = records.filter((r) => r.status === 'retired').reduce((n, r) => n + (r.bytes ?? 0), 0);
  return { ok: true, value: { repo, remoteFresh, records, bytesFreed } };
}

// Read-only checks of the worktree retire step: the worktree list, whether a worktree holds only build output, and
// proof that its head is safe elsewhere. Every git call goes through `run(cmd, args, { cwd })`, which returns
// { ok, out } (the merge train's tryRun shape), so tests and the merge train can supply their own.
import path from 'node:path';
import { entryPath, realPath } from '../lib/real-path.mjs';

/** Ignored directory names that are disposable build or test output; any other ignored file blocks retirement. */
export const BUILD_DIRS = new Set([
  'target', 'node_modules', '.next', 'dist', 'build', 'out', 'coverage', '.turbo', '.parcel-cache', '.vite',
  'test-results', 'playwright-report', '__pycache__', '.pytest_cache', '.mypy_cache', '.ruff_cache', '.nyc_output',
]);

/** A path in the form git prints (forward slashes, no trailing slash), compared case-insensitively on Windows. */
export function samePath(a, b) {
  const norm = (p) => entryPath(String(p)).replace(/\\/g, '/').replace(/\/+$/, '');
  return process.platform === 'win32' ? norm(a).toLowerCase() === norm(b).toLowerCase() : norm(a) === norm(b);
}

/** True when `inner` is `outer` or lies inside it. */
export function isInside(inner, outer) {
  const rel = path.relative(path.resolve(outer), path.resolve(inner));
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

/** Parse `git worktree list --porcelain`: [{ path, head, branch, locked, prunable, primary }]. */
export function parseWorktrees(text) {
  return String(text).split(/\r?\n\r?\n/).filter((b) => b.trim()).map((block, i) => {
    const lines = block.split(/\r?\n/).map((l) => l.trim());
    const value = (key) => lines.find((l) => l === key || l.startsWith(`${key} `))?.slice(key.length + 1) ?? null;
    const branch = value('branch');
    return {
      path: value('worktree'),
      head: value('HEAD'),
      branch: branch ? branch.replace(/^refs\/heads\//, '') : null,
      locked: lines.some((l) => l === 'locked' || l.startsWith('locked ')),
      prunable: lines.some((l) => l === 'prunable' || l.startsWith('prunable ')),
      primary: i === 0,
    };
  });
}

/** The worktrees of the repository that `anyCheckout` belongs to. */
export function listWorktrees(run, anyCheckout) {
  const r = run('git', ['worktree', 'list', '--porcelain'], { cwd: anyCheckout });
  return r.ok ? { ok: true, value: parseWorktrees(r.out) } : { ok: false, error: `git worktree list failed: ${r.out}` };
}

/** Classify `git status --porcelain --untracked-files=all --ignored` output: build output names, and anything else. */
export function classifyStatus(text) {
  const build = new Set();
  const other = [];
  for (const line of String(text).split(/\r?\n/).filter((l) => l.trim())) {
    const m = /^!!\s+(.*)$/.exec(line.trim());
    const segs = m ? m[1].replace(/^"|"$/g, '').split('/').filter(Boolean) : [];
    const hit = segs.find((s) => BUILD_DIRS.has(s));
    if (hit) build.add(hit);
    else other.push(line.trim());
  }
  return { build: [...build].sort(), other };
}

/**
 * The remote-tracking refs holding `head` that belong to the remote fetched in this run. A ref of any other remote may
 * be long gone there, so it proves nothing; neither does any ref when the fetch failed or was skipped.
 */
export function fetchedRefs(run, head, opts) {
  if (!opts.remoteFresh) return [];
  const r = run('git', ['branch', '-r', '--contains', head], { cwd: opts.repo });
  const own = `${opts.remote ?? 'origin'}/`;
  return r.ok ? r.out.split(/\r?\n/).map((l) => l.trim()).filter((l) => l.startsWith(own) && !l.includes('->')) : [];
}

/**
 * Proof that a worktree's head is safe without it, in order: it is a merged PR's head the caller passed, it is an
 * ancestor of the integration ref, a tracking ref of the freshly fetched remote contains it, or gh reports a merged PR with
 * that head for the branch. Returns { ok, value: proof } or { ok: false, error }.
 */
export function proveSafe(run, wt, opts) {
  if (opts.mergedHeads?.has(wt.head)) return { ok: true, value: `head ${wt.head.slice(0, 12)} is a merged PR head` };
  const cwd = opts.repo;
  if (opts.integration && run('git', ['merge-base', '--is-ancestor', wt.head, opts.integration], { cwd }).ok) {
    return { ok: true, value: `head is in ${opts.integration}` };
  }
  const refs = fetchedRefs(run, wt.head, opts);
  if (refs.length) return { ok: true, value: `head is pushed (${refs[0]})` };
  if (mergedPrHead(run, wt, opts)) return { ok: true, value: `head is the head of a merged PR of ${wt.branch}` };
  return { ok: false, error: 'head is not merged or pushed' };
}

export function mergedPrHead(run, wt, opts) {
  if (!opts.useGh || !wt.branch) return false;
  const r = run('gh', ['pr', 'list', '--state', 'merged', '--head', wt.branch, '--json', 'headRefOid', '--jq', '.[].headRefOid'], { cwd: opts.repo });
  return r.ok && r.out.split(/\s+/).includes(wt.head);
}

/**
 * True when the worktree's work is shown to be merged, not merely safe elsewhere: a merged PR head, or a commit that
 * reached the integration ref through a merge. A head on the integration ref's own line, or a branch that never moved,
 * looks the same as a freshly cut one and does not count.
 */
export function shownMerged(run, wt, opts) {
  if (opts.mergedHeads?.has(wt.head) || mergedPrHead(run, wt, opts)) return true;
  const cwd = opts.repo;
  if (!opts.integration || !run('git', ['merge-base', '--is-ancestor', wt.head, opts.integration], { cwd }).ok) return false;
  const line = run('git', ['rev-list', '--first-parent', opts.integration], { cwd });
  if (!line.ok || line.out.split(/\s+/).includes(wt.head)) return false;
  if (!wt.branch) return true;
  const moves = run('git', ['reflog', 'show', '--format=%H', `refs/heads/${wt.branch}`], { cwd });
  return moves.ok && moves.out.split(/\s+/).filter(Boolean).length > 1;
}

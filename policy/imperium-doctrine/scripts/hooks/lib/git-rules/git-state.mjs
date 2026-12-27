// Git command-line state for the git guard: global options (-C, -c, --git-dir, --work-tree) and the repository
// queries behind the rewrite and tag rules.
import { spawnSync } from 'node:child_process';
import path from 'node:path';

// These Git calls inherit the whole environment, GIT_DIR and the like included: the guard must see the repository that
// the guarded command sees.

/** Longest a single repository query may take. A caller with a deadline of its own passes a shorter budget. */
const QUERY_TIMEOUT_MS = 5000;
const fullBudget = () => QUERY_TIMEOUT_MS;

/** Run one read-only Git query, ended after `budget()` milliseconds. */
const runQuery = (args, cwd, budget) =>
  spawnSync('git', args, { cwd, encoding: 'utf8', timeout: Math.min(QUERY_TIMEOUT_MS, budget()), windowsHide: true });

/** Split `git <globals> <sub> <rest>`: the global options seen, the subcommand and its arguments. */
export function parseGitGlobals(args) {
  const g = { dirs: [], gitDir: null, workTree: null, configKeys: [] };
  let i = 0;
  while (i < args.length) {
    const a = args[i];
    if (a === '-C') {
      g.dirs.push(args[i + 1] ?? '');
      i += 2;
    } else if (a === '-c' || a === '--config-env') {
      g.configKeys.push(String(args[i + 1] ?? '').split('=')[0]);
      i += 2;
    } else if (a.startsWith('--config-env=')) {
      g.configKeys.push(a.slice('--config-env='.length).split('=')[0]);
      i++;
    } else if (a === '--git-dir') {
      g.gitDir = args[i + 1] ?? null;
      i += 2;
    } else if (a.startsWith('--git-dir=')) {
      g.gitDir = a.slice('--git-dir='.length);
      i++;
    } else if (a === '--work-tree') {
      g.workTree = args[i + 1] ?? null;
      i += 2;
    } else if (a.startsWith('--work-tree=')) {
      g.workTree = a.slice('--work-tree='.length);
      i++;
    } else if (a === '--namespace' || a === '--super-prefix') {
      i += 2;
    } else if (a.startsWith('-')) {
      i++;
    } else {
      break;
    }
  }
  return { globals: g, sub: args[i], rest: args.slice(i + 1) };
}

/**
 * True when HEAD is an ancestor of target (moving there is a fast-forward and rewrites nothing).
 * Unknown (git error, unresolvable target) counts as true: the guard fails open.
 */
export function headIsAncestorOf(globals, cwd, target, budget = fullBudget) {
  try {
    let dir = cwd || process.cwd();
    for (const d of globals.dirs) if (d) dir = path.resolve(dir, d);
    const args = [];
    if (globals.gitDir) args.push('--git-dir', globals.gitDir);
    if (globals.workTree) args.push('--work-tree', globals.workTree);
    args.push('merge-base', '--is-ancestor', 'HEAD', target);
    const r = runQuery(args, dir, budget);
    return r.status !== 1;
  } catch {
    return true;
  }
}

/** Default "is <name> a local tag" check: `git show-ref --verify --quiet refs/tags/<name>`. An error counts as false. */
export function refIsTag(globals, cwd, name, budget = fullBudget) {
  try {
    let dir = cwd || process.cwd();
    for (const d of globals.dirs) if (d) dir = path.resolve(dir, d);
    const args = [];
    if (globals.gitDir) args.push('--git-dir', globals.gitDir);
    args.push('show-ref', '--verify', '--quiet', `refs/tags/${name}`);
    const r = runQuery(args, dir, budget);
    return r.status === 0;
  } catch {
    return false;
  }
}

/** Default "is HEAD on a remote-tracking branch" check: `git branch -r --contains HEAD` non-empty. */
export function headIsPushed(globals, cwd, budget = fullBudget) {
  try {
    let dir = cwd || process.cwd();
    for (const d of globals.dirs) if (d) dir = path.resolve(dir, d);
    const args = [];
    if (globals.gitDir) args.push('--git-dir', globals.gitDir);
    if (globals.workTree) args.push('--work-tree', globals.workTree);
    args.push('branch', '-r', '--contains', 'HEAD');
    const r = runQuery(args, dir, budget);
    return r.status === 0 && String(r.stdout ?? '').trim() !== '';
  } catch {
    return false;
  }
}

/**
 * Branch names a leaf may never push to besides the fixed list: the default branch (`refs/remotes/<remote>/HEAD`, else
 * `init.defaultBranch`) and the comma-separated `DOCTRINE_INTEGRATION_BRANCH` environment variable. Returns lower-case
 * names. A failed query contributes nothing; the fixed list in the push rule still applies.
 */
export function protectedBranchNames(globals, cwd, remote, budget = fullBudget, env = process.env) {
  const names = new Set(String(env.DOCTRINE_INTEGRATION_BRANCH ?? '').split(',').map((s) => s.trim().toLowerCase()).filter(Boolean));
  let dir = cwd || process.cwd();
  for (const d of globals.dirs) if (d) dir = path.resolve(dir, d);
  const base = globals.gitDir ? ['--git-dir', globals.gitDir] : [];
  const query = (args) => {
    try {
      const r = runQuery([...base, ...args], dir, budget);
      return r.status === 0 ? String(r.stdout ?? '').trim() : '';
    } catch {
      return '';
    }
  };
  const head = query(['symbolic-ref', '--short', `refs/remotes/${remote}/HEAD`]);
  if (head.startsWith(`${remote}/`)) names.add(head.slice(remote.length + 1).toLowerCase());
  const init = query(['config', 'init.defaultBranch']);
  if (init) names.add(init.toLowerCase());
  return names;
}

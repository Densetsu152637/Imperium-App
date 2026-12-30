// What the repository knows about a push, from read-only Git queries. Every query has a time limit, none may contact a
// remote, and a query that fails leaves its fact unknown.
import { execFile } from 'node:child_process';
import path from 'node:path';

const MOST_REMOTES = 10;

/**
 * @param {string} repository the folder Git started the hook in
 * @param {() => number} timeLeft milliseconds left for all queries together
 * @returns {(...args: string[]) => Promise<{code: number|null, out: string}>} code null: no answer
 */
export function gitReader(repository, timeLeft) {
  const env = { ...process.env, GIT_NO_LAZY_FETCH: '1', GIT_TERMINAL_PROMPT: '0', GIT_OPTIONAL_LOCKS: '0' };
  // Windows looks for a program in the working folder first, so that folder is this script's and not the repository's.
  const options = { cwd: import.meta.dirname, env, encoding: 'utf8', windowsHide: true, maxBuffer: 4 * 1024 * 1024 };
  return (...args) => new Promise((resolve) => {
    const timeout = Math.floor(timeLeft());
    if (timeout <= 0) return resolve({ code: null, out: '' });
    execFile('git', ['-C', repository, ...args], { ...options, timeout, killSignal: 'SIGKILL' }, (error, out) => {
      const code = error ? error.code : 0;
      resolve({ code: Number.isInteger(code) ? code : null, out });
    });
  });
}

/** How the old remote commit relates to the new one; the names are those `judgeUpdate` takes. */
export async function compareHistory(git, { oldId, newId }) {
  const ancestry = await git('merge-base', '--is-ancestor', oldId, newId);
  if (ancestry.code === 0) return 'fast-forward';
  if (ancestry.code === 1) return 'rewrite';
  if (ancestry.code === null) return 'unknown';
  const present = await git('cat-file', '-e', oldId);
  return present.code === 1 ? 'old-commit-missing' : 'unknown';
}

/** The configured remote behind the push. Git passes the URL as the name when the push named a URL. */
async function remoteNameOf(git, name, url) {
  if (name !== url) return name;
  const remotes = (await git('remote')).out.split('\n').filter(Boolean).slice(0, MOST_REMOTES);
  for (const remote of remotes) {
    const urls = (await git('remote', 'get-url', '--push', '--all', remote)).out.split('\n');
    if (urls.includes(url)) return remote;
  }
  return null;
}

/** The ref the checked-out branch follows on this remote, or null. */
async function ownUpstream(git, remote) {
  const branch = (await git('symbolic-ref', '--quiet', '--short', 'HEAD')).out.trim();
  if (!branch || !remote) return null;
  const follows = (await git('config', '--get', `branch.${branch}.remote`)).out.trim();
  return follows === remote ? (await git('config', '--get', `branch.${branch}.merge`)).out.trim() || null : null;
}

/** Protected names beyond the fixed ones, and whether the remote's default branch is known. */
export async function branchFacts(git, name, url) {
  const remote = await remoteNameOf(git, name, url);
  const head = remote ? (await git('symbolic-ref', '--quiet', `refs/remotes/${remote}/HEAD`)).out.trim() : '';
  const prefix = `refs/remotes/${remote}/`;
  const defaultBranch = head.startsWith(prefix) ? head.slice(prefix.length) : null;
  // The same sources as the text guard: the first-branch setting and the integration branches a session names.
  const configured = [(await git('config', '--get', 'init.defaultBranch')).out, ...(process.env.DOCTRINE_INTEGRATION_BRANCH ?? '').split(',')]
    .map((branch) => branch.trim()).filter(Boolean);
  return {
    names: defaultBranch ? [defaultBranch, ...configured] : configured,
    defaultKnown: defaultBranch !== null,
    ownUpstream: defaultBranch ? null : await ownUpstream(git, remote),
  };
}

/** The name of the repository's main folder, the same for all its worktrees; never its path. */
export async function repositoryName(git, repository) {
  const common = (await git('rev-parse', '--path-format=absolute', '--git-common-dir')).out.trim();
  if (!common) return path.basename(repository);
  return path.basename(common) === '.git' ? path.basename(path.dirname(common)) : path.basename(common);
}

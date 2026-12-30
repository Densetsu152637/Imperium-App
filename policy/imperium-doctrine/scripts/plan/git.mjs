// The few questions the plan tool asks Git, always as an argument list and without a shell.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { programPath } from '../lib/helpers.mjs';
import { attempt, err, ok } from './result.mjs';
import { clean } from './text.mjs';

const KEPT_RE = /^GIT_(SSH|SSH_COMMAND|SSH_VARIANT|ASKPASS|SSL_.+|HTTP_.+|PROXY_.+|(AUTHOR|COMMITTER)_(NAME|EMAIL)|CONFIG_(GLOBAL|SYSTEM|NOSYSTEM)|EXEC_PATH|TRACE.*)$/i;
/**
 * The environment for every git and gh that this tool starts. Inside a hook, Git sets GIT_DIR, GIT_INDEX_FILE and others,
 * and they would make our command work on that repository instead of the folder we name. So every GIT_ variable is left out
 * except those that say who the user is and how to reach a server.
 */
export const gitEnv = (from = process.env) => Object.fromEntries(Object.entries(from).filter(([k]) => !/^GIT_/i.test(k) || KEPT_RE.test(k)));

/**
 * Run git in a folder with input on stdin. options: { input, indexFile, timeout, isBytes }. Returns its output, or its
 * message and exit status. Git never asks for a password here; it fails instead.
 */
export function gitWith(cwd, { input = '', indexFile, timeout = 60000, isBytes = false, noLazyFetch = false }, ...args) {
  try {
    return ok(execFileSync(programPath('git'), ['-C', cwd, ...args], {
      env: { ...gitEnv(), GIT_TERMINAL_PROMPT: '0', ...(noLazyFetch ? { GIT_NO_LAZY_FETCH: '1' } : {}), ...(indexFile ? { GIT_INDEX_FILE: indexFile } : {}) },
      input: Buffer.from(input), encoding: isBytes ? 'buffer' : 'utf8', windowsHide: true, timeout, maxBuffer: 1 << 28, stdio: ['pipe', 'pipe', 'pipe'],
    }));
  } catch (e) {
    const message = e.code === 'ENOENT' ? 'git is not installed or not on PATH' : e.code === 'ETIMEDOUT' ? 'git gave no answer in time' : clean(String(e.stderr || e.message), 300);
    return { ...err(message), status: e.status ?? null };
  }
}

/** Run git in a folder. Returns its output without the last line break, or its message and exit status. */
export function git(cwd, ...args) {
  const r = gitWith(cwd, {}, ...args);
  return r.ok ? ok(r.value.replace(/\r?\n$/, '')) : r;
}

/** The one spelling of an existing path: links resolved, the case of the disk, forward slashes. */
export const realPath = (p) => fs.realpathSync.native(p).split(path.sep).join('/');

/**
 * What the file system says about the repository around an existing folder, without asking Git:
 * { top, gitDir (private to this worktree), commonDir }, or null when no parent holds a `.git`.
 */
export function repositoryAround(folder) {
  const start = attempt(() => fs.realpathSync.native(folder));
  if (!start.ok) return null;
  for (let at = start.value; ; at = path.dirname(at)) {
    const mark = path.join(at, '.git');
    const seen = attempt(() => fs.statSync(mark, { throwIfNoEntry: false }));
    if (!seen.ok || seen.value) {
      const link = seen.value?.isFile() ? attempt(() => /^gitdir: (.+?)\s*$/m.exec(fs.readFileSync(mark, 'utf8'))?.[1]).value : null;
      const gitDir = link ? path.resolve(at, link) : mark;
      const common = attempt(() => fs.readFileSync(path.join(gitDir, 'commondir'), 'utf8').trim());
      return { top: at, gitDir, commonDir: common.ok ? path.resolve(gitDir, common.value) : gitDir };
    }
    if (path.dirname(at) === at) return null;
  }
}

/**
 * The worktree that holds a folder, as Git sees it: { top, gitDir (private to this worktree), commonDir }; null outside Git.
 * When a parent holds a `.git` but Git does not answer (not installed, or it refuses the owner), that is an error and
 * never "outside Git": such a folder would otherwise get rules and claims of its own.
 */
export function worktreeOf(folder) {
  if (!repositoryAround(folder)) return ok(null);
  const read = git(folder, 'rev-parse', '--path-format=absolute', '--show-toplevel', '--absolute-git-dir', '--git-common-dir');
  if (!read.ok) return err(`${folder} is in a Git repository, but Git does not answer: ${read.error}`);
  const [top, gitDir, commonDir] = read.value.split(/\r?\n/);
  return attempt(() => ({ top: realPath(top), gitDir: realPath(gitDir), commonDir: realPath(commonDir) }));
}

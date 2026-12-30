// Where `view` may write. The page holds the whole plan, so it must not land where Git would pick it up.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { programPath } from '../../lib/helpers.mjs';
import { gitEnv } from '../git.mjs';
import { attempt, err, ok } from '../result.mjs';

/** Run git in a folder, ignoring any repository that the caller's environment points at. Returns { status, stdout }. */
function git(cwd, args) {
  const found = attempt(() => programPath('git'));
  // As a program that could not be started looks to the callers.
  return found.ok
    ? spawnSync(found.value, args, { cwd, env: gitEnv(), encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 2 ** 30, windowsHide: true, timeout: 10000 })
    : { status: null, stdout: '', error: Object.assign(new Error(found.error), { code: 'ENOENT' }) };
}

const parents = (dir) => (path.dirname(dir) === dir ? [dir] : [dir, ...parents(path.dirname(dir))]);
const isLink = (file) => fs.lstatSync(file, { throwIfNoEntry: false })?.isSymbolicLink() ?? false;

/**
 * The path as the file system spells it: links and junctions of the folder resolved, and the true case and long names of
 * whatever exists. A link in the place of the file itself stays, because writing replaces the link and not its target.
 */
function realTarget(file) {
  const existing = parents(path.dirname(file)).find((d) => fs.existsSync(d));
  if (!existing) throw new Error(`no such folder: ${path.dirname(file)}`);
  const folder = fs.realpathSync.native(existing);
  const target = path.join(folder, path.relative(existing, file));
  return { folder, target: fs.existsSync(target) && !isLink(target) ? fs.realpathSync.native(target) : target };
}

/** Names that some file system takes for the same file: equal apart from case and Unicode composition. */
const sameName = (name) => name.normalize('NFC').toUpperCase().toLowerCase();

/** What Git says about target, seen from a folder above it: 'tracked', 'ignored', 'not ignored', or 'unknown' when it fails. */
function gitState(folder, target) {
  const prefix = git(folder, ['rev-parse', '--show-prefix']);
  const files = git(folder, ['ls-files', '-z', '--full-name', '--', ':/']);
  if (prefix.status !== 0 || files.status !== 0) return 'unknown';
  // Compared here, because Git compares the case of tracked paths even where the file system does not.
  const inRepo = sameName(prefix.stdout.replace(/\r?\n$/, '') + path.relative(folder, target).split(path.sep).join('/'));
  if (files.stdout.split('\0').some((f) => sameName(f) === inRepo)) return 'tracked';
  return { 0: 'ignored', 1: 'not ignored' }[git(folder, ['check-ignore', '-q', '--', target]).status] ?? 'unknown';
}

const REFUSED = { tracked: 'tracked', 'not ignored': 'not ignored', unknown: 'Git cannot say whether it is ignored' };

/**
 * The real path the page will be written to, or an error. Inside a Git work tree the file must be ignored and untracked,
 * unless force is set. When Git cannot answer, the answer is no.
 */
export function checkTarget(file, { force = false } = {}) {
  if (!/\.html?$/i.test(file)) return err(`--out must name an .html file (got ${path.basename(file)})`);
  const real = attempt(() => realTarget(file));
  if (!real.ok) return real;
  const { folder, target } = real.value;
  if (force || !parents(folder).some((d) => fs.existsSync(path.join(d, '.git')))) return ok(target);
  const state = gitState(folder, target);
  if (state === 'ignored') return ok(target);
  return err(`${target} is inside a Git repository and ${REFUSED[state]}; the page contains the plan's whole text. Write it elsewhere, ignore it, or pass --force`);
}

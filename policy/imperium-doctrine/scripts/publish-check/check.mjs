// Publish check: a read-only verification of a branch before a push and before `gh pr create` or `ready`.
// Result-style: runCheck returns { ok, value } or { ok, error }; it never pushes, fetches or writes.
import { isUtf8 } from 'node:buffer';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { programPath, withoutGitLocation } from '../lib/helpers.mjs';
import { explicitBase } from './base.mjs';
import { verifyStatusFilters } from './status.mjs';

/** Longest path list returned in one field. */
export const LIST_MAX = 50;
/** Largest PR body read. */
export const BODY_MAX_BYTES = 65536;

const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });
const NO_DIFF_HELPERS = ['--no-ext-diff', '--no-textconv'];
// Read per call, without the variables that would send Git to another repository than `repo`.
/** A path with forward slashes. */
const slashed = (p) => String(p).split('\\').join('/');
function gitEnv() {
  // GIT_CONFIG redirects only git config. All commands in the check need the same configuration view.
  const inherited = Object.fromEntries(Object.entries(withoutGitLocation()).filter(([key]) => !/^GIT_CONFIG$/i.test(key)));
  return { ...inherited, GIT_OPTIONAL_LOCKS: '0', GIT_NO_LAZY_FETCH: '1', LC_ALL: 'C' };
}

function git(repo, command, { originalHistory = false, raw = false, input } = {}) {
  try {
    const historyArgs = originalHistory ? ['-c', 'core.commitGraph=false'] : [];
    const args = ['-c', 'core.quotepath=off', '-c', 'core.fsmonitor=false', ...historyArgs, ...command];
    const bytes = execFileSync(programPath('git'), args, {
      cwd: repo,
      env: { ...gitEnv(), ...(originalHistory ? { GIT_NO_REPLACE_OBJECTS: '1' } : {}) },
      input, stdio: [input === undefined ? 'ignore' : 'pipe', 'pipe', 'pipe'], maxBuffer: 16 * 1024 * 1024,
    });
    if (!isUtf8(bytes)) return err('git returned non-UTF-8 output');
    const output = bytes.toString('utf8');
    return ok(raw ? output : output.trim());
  } catch (e) {
    const details = String(e.stderr ?? '').trim() || e.message;
    return { ...err(details.split('\n')[0]), status: e.status };
  }
}

const normalizeClaim = (file) => (process.platform === 'win32' ? slashed(file) : String(file)).replace(/^\.\//, '');
const bounded = (list) => [...new Set(list)].sort().slice(0, LIST_MAX);

// The report renders two unquoted push arguments. Keep both names literal and reject refspecs and options.
function checkedOutHead(readGit, remote, branch) {
  if (typeof remote !== 'string' || !/^[\p{L}\p{N}_][\p{L}\p{N}_.-]*$/u.test(remote) || remote.includes('..') || remote.endsWith('.')) {
    return err('expected a plain remote name');
  }
  if (typeof branch !== 'string' || !/^[\p{L}\p{N}_][\p{L}\p{N}_./+-]*$/u.test(branch) || branch.startsWith('refs/')) {
    return err('expected a local branch name');
  }
  const current = readGit(['symbolic-ref', '--quiet', 'HEAD']);
  if (!current.ok || current.value !== `refs/heads/${branch}`) return err('branch must be the checked-out local branch');
  return readGit(['rev-parse', '--verify', 'HEAD^{commit}']);
}

/** The integration ref the branch is compared against: `<remote>/<branch>` when it exists, else `<remote>/HEAD`, else `<remote>/main`. */
function baseRef(readGit, remote, branch) {
  for (const name of [branch, 'HEAD', 'main']) {
    const ref = `refs/remotes/${remote}/${name}`;
    if (readGit(['rev-parse', '--verify', '--quiet', `${ref}^{commit}`]).ok) return ref;
  }
  return null;
}

function verifyHistory(readGit) {
  if (Object.keys(process.env).some((key) => /^GIT_(?:GRAFT|SHALLOW)_FILE$/i.test(key))) {
    return err('--base requires commit history without alternate graft or shallow files');
  }
  const shallow = readGit(['rev-parse', '--is-shallow-repository']);
  if (!shallow.ok || shallow.value !== 'false') return err('--base requires a complete, non-shallow repository');
  const grafts = readGit(['rev-parse', '--path-format=absolute', '--git-path', 'info/grafts'], { raw: true });
  if (!grafts.ok) return err('cannot locate the repository grafts file for --base');
  const file = grafts.value.replace(/\r?\n$/, '');
  if (!path.isAbsolute(file)) return err('cannot verify the repository grafts file for --base');
  try {
    if (fs.lstatSync(file, { throwIfNoEntry: false })) return err('--base requires a repository without info/grafts');
  } catch {
    return err('cannot inspect the repository grafts file for --base');
  }
  return ok(null);
}

/** The required PR body fields and how each is recognised. */
export const BODY_FIELDS = [
  ['body', (t) => t.trim().length > 0],
  ['validation', (t) => /\b(validation|validated|tests?|checks?)\b/i.test(t)],
];

function checkPr(bodyFile, attribution) {
  if (!bodyFile) return ok([]);
  let text;
  try {
    if (fs.statSync(bodyFile).size > BODY_MAX_BYTES) return err(`the PR body file is over ${BODY_MAX_BYTES} bytes`);
    text = fs.readFileSync(bodyFile, 'utf8');
  } catch (e) {
    return err(`the PR body file ${slashed(bodyFile)} cannot be read (${e.code ?? 'error'})`);
  }
  const fields = attribution ? [...BODY_FIELDS, ['attribution', (t) => attribution.test(t)]] : BODY_FIELDS;
  return ok(fields.map(([field, test]) => ({ field, ok: test(text) })));
}

/**
 * Verify a branch before publication. Options: repo, branch, reviewedHead, claimedPaths[], prBody? (a file holding the
 * PR body), attribution? (a RegExp the PR body must match), remote? (default origin), base? (literal first-push integration branch), env?. Returns a Result containing the report.
 *
 * A caller with a result-file format of its own passes checkResult(file, pointer, env) => { match, problem }; then
 * claimedResult is required and pointer is checked too. Without checkResult both are refused, never silently skipped.
 */
export function runCheck(o) {
  const { repo, branch, reviewedHead, claimedResult, checkResult } = o;
  const claimedPaths = o.claimedPaths ?? [];
  const remote = o.remote ?? 'origin';
  if (!checkResult && (claimedResult || o.pointer)) return err('no result-file checker is configured, so a result file or pointer cannot be checked');
  if (!repo || !branch || !reviewedHead || (checkResult && !claimedResult)) {
    return err(`repo, branch${checkResult ? ', reviewedHead and claimedResult' : ' and reviewedHead'} are required`);
  }
  if (!fs.existsSync(repo)) return err(`repo ${slashed(repo)} does not exist`);
  const explicit = o.base !== undefined;
  const readGitAt = (folder, args, options) => git(folder, args, { ...options, originalHistory: explicit });
  const readGit = (args, options) => readGitAt(repo, args, options);
  const head = checkedOutHead(readGit, remote, branch);
  if (!head.ok) return head;
  if (explicit) {
    const history = verifyHistory(readGit);
    if (!history.ok) return history;
  }
  const reviewed = readGit(['rev-parse', '--verify', '--end-of-options', `${reviewedHead}^{commit}`]);
  if (!reviewed.ok) return err(`reviewedHead ${reviewedHead}: ${reviewed.error}`);
  const statusFilters = verifyStatusFilters(readGitAt, repo);
  if (!statusFilters.ok) return statusFilters;
  const status = readGit(['status', '--porcelain', '--untracked-files=all', ...(explicit ? ['--ignore-submodules=none'] : [])]);
  if (!status.ok) return err(`git status: ${status.error}`);
  const comparison = explicit ? explicitBase(readGit, { remote, branch, base: o.base, head: head.value }) : ok(null);
  if (!comparison.ok) return comparison;
  const base = comparison.value?.ref ?? baseRef(readGit, remote, branch);
  const ahead = readGit(['rev-list', '--count', `${reviewed.value}..${head.value}`]);
  if (!ahead.ok) return err(`git rev-list: ${ahead.error}`);
  // The commits to be published are those the remote does not have; with no base ref, only the head commit.
  const changed = comparison.value
    ? readGit(['diff', '--name-only', '-z', '--no-renames', '--no-relative', ...NO_DIFF_HELPERS,
      '--ignore-submodules=none', comparison.value.commit, head.value, '--'], { raw: true })
    : readGit(base
      ? ['diff', '--name-only', '-z', ...NO_DIFF_HELPERS, `${base}...${head.value}`]
      : ['show', '--name-only', '-z', ...NO_DIFF_HELPERS, '--format=', head.value], { raw: true });
  if (!changed.ok) return err(`git diff: ${changed.error}`);
  const inCommit = changed.value.split('\0').filter(Boolean);
  const claimed = claimedPaths.map(normalizeClaim);
  const pointer = checkResult ? checkResult(claimedResult, o.pointer, o.env ?? process.env) : { match: true, problem: null };
  const pr = checkPr(o.prBody, o.attribution);
  if (!pr.ok) return err(pr.error);

  const reviewedHeadMatches = head.value === reviewed.value;
  const pathsClaimedNotInCommit = bounded(claimed.filter((p) => !inCommit.includes(p)));
  const pathsInCommitNotClaimed = bounded(inCommit.filter((p) => !claimed.includes(p)));
  const clean = status.value === '';
  const aheadOfReviewed = Number(ahead.value);
  const prOk = pr.value.every((f) => f.ok);
  const report = {
    clean, head: head.value, reviewedHeadMatches, aheadOfReviewed, pathsClaimedNotInCommit, pathsInCommitNotClaimed,
    ...(comparison.value ? { comparisonRef: comparison.value.ref, comparisonCommit: comparison.value.commit } : {}),
    ...(checkResult ? { pointerMatchesFile: pointer.match } : {}), prBodyFields: pr.value, pushRef: `${remote} HEAD:refs/heads/${branch}`,
    ready: clean && reviewedHeadMatches && aheadOfReviewed === 0 && pathsClaimedNotInCommit.length === 0
      && pathsInCommitNotClaimed.length === 0 && pointer.match && prOk,
  };
  if (pointer.problem) report.pointerProblem = pointer.problem;
  // Checks the caller did not ask for; `ready` does not cover them.
  const unchecked = [];
  if (!o.prBody) unchecked.push('prBody');
  if (checkResult && !o.pointer) unchecked.push('pointer');
  if (unchecked.length) report.unchecked = unchecked;
  if (!base) report.note = `no ${remote} base ref; compared the head commit only`;
  return ok(report);
}

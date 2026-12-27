// Publish check: the read-only verification root does by hand before a push and before `gh pr create` or `ready`.
// Result-style: runCheck returns { ok, value } or { ok, error }; it never pushes, fetches or writes.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { withoutGitLocation } from '../hooks/lib/hook-io.mjs';
import { countVerdicts, parsePointer, pointerTaskId, readResultFile, slashed } from '../hooks/lib/report-inbox.mjs';

/** Longest path list returned in one field. */
export const LIST_MAX = 50;
/** Largest PR body read. */
export const BODY_MAX_BYTES = 65536;

const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });
// Read per call, without the variables that would send Git to another repository than `repo`.
const gitEnv = () => ({ ...withoutGitLocation(), GIT_OPTIONAL_LOCKS: '0', LC_ALL: 'C' });

function git(repo, args) {
  try {
    return ok(execFileSync('git', ['-c', 'core.quotepath=off', ...args], { cwd: repo, env: gitEnv(), encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 16 * 1024 * 1024 }).trim());
  } catch (e) {
    return err(String(e.stderr || e.message).trim().split('\n')[0]);
  }
}

const norm = (p) => slashed(p).replace(/^\.\//, '');
const bounded = (list) => [...new Set(list)].sort().slice(0, LIST_MAX);

// The report renders two unquoted push arguments. Keep both names literal and reject refspecs and options.
function checkedOutHead(repo, remote, branch) {
  if (typeof remote !== 'string' || !/^[\p{L}\p{N}_][\p{L}\p{N}_.-]*$/u.test(remote) || remote.includes('..') || remote.endsWith('.')) {
    return err('expected a plain remote name');
  }
  if (typeof branch !== 'string' || !/^[\p{L}\p{N}_][\p{L}\p{N}_./+-]*$/u.test(branch) || branch.startsWith('refs/')) {
    return err('expected a local branch name');
  }
  const current = git(repo, ['symbolic-ref', '--quiet', 'HEAD']);
  if (!current.ok || current.value !== `refs/heads/${branch}`) return err('branch must be the checked-out local branch');
  return git(repo, ['rev-parse', '--verify', 'HEAD^{commit}']);
}

/** The integration ref the branch is compared against: `<remote>/<branch>` when it exists, else `<remote>/HEAD`, else `<remote>/main`. */
function baseRef(repo, remote, branch) {
  for (const name of [branch, 'HEAD', 'main']) {
    const ref = `refs/remotes/${remote}/${name}`;
    if (git(repo, ['rev-parse', '--verify', '--quiet', `${ref}^{commit}`]).ok) return ref;
  }
  return null;
}

/** The required PR body fields and how each is recognised. */
export const BODY_FIELDS = [
  ['body', (t) => t.trim().length > 0],
  ['validation', (t) => /\b(validation|validated|tests?|checks?)\b/i.test(t)],
  ['attribution', (t) => /Generated with \[?Claude Code/i.test(t)],
];

function checkPr(bodyFile) {
  if (!bodyFile) return ok([]);
  let text;
  try {
    if (fs.statSync(bodyFile).size > BODY_MAX_BYTES) return err(`the PR body file is over ${BODY_MAX_BYTES} bytes`);
    text = fs.readFileSync(bodyFile, 'utf8');
  } catch (e) {
    return err(`the PR body file ${slashed(bodyFile)} cannot be read (${e.code ?? 'error'})`);
  }
  return ok(BODY_FIELDS.map(([field, test]) => ({ field, ok: test(text) })));
}

/** Compare the pointer line with the result file; true only when the file is valid and every part agrees. */
function checkPointer(resultFile, pointer, env) {
  const file = readResultFile(resultFile, env);
  if (!file.ok) return { match: false, problem: file.error };
  if (!pointer) return { match: true, problem: null };
  const p = parsePointer(pointer);
  if (!p.ok) return { match: false, problem: p.error };
  const r = file.value;
  const c = countVerdicts(r);
  const problems = [
    pointerTaskId(r.task_id) !== p.value.taskId && 'task id differs',
    r.status !== p.value.status && 'status differs',
    (c.passed !== p.value.passed || c.total !== p.value.total) && `counts differ (file ${c.passed}/${c.total}, pointer ${p.value.passed}/${p.value.total})`,
    path.resolve(p.value.file) !== path.resolve(resultFile) && 'pointer names another file',
  ].filter(Boolean);
  return { match: problems.length === 0, problem: problems.join('; ') || null };
}

/**
 * Verify a branch before publication. Options: repo, branch, reviewedHead, claimedPaths[], claimedResult, pointer?,
 * prBody? (a file holding the PR body), remote? (default origin), env?. Result of the report object.
 */
export function runCheck(o) {
  const { repo, branch, reviewedHead, claimedResult } = o;
  const claimedPaths = o.claimedPaths ?? [];
  const remote = o.remote ?? 'origin';
  if (!repo || !branch || !reviewedHead || !claimedResult) return err('repo, branch, reviewedHead and claimedResult are required');
  if (!fs.existsSync(repo)) return err(`repo ${slashed(repo)} does not exist`);
  const head = checkedOutHead(repo, remote, branch);
  if (!head.ok) return head;
  const reviewed = git(repo, ['rev-parse', '--verify', '--end-of-options', `${reviewedHead}^{commit}`]);
  if (!reviewed.ok) return err(`reviewedHead ${reviewedHead}: ${reviewed.error}`);
  const status = git(repo, ['status', '--porcelain', '--untracked-files=all']);
  if (!status.ok) return err(`git status: ${status.error}`);
  const base = baseRef(repo, remote, branch);
  const ahead = git(repo, ['rev-list', '--count', `${reviewed.value}..${head.value}`]);
  if (!ahead.ok) return err(`git rev-list: ${ahead.error}`);
  // The commits to be published are those the remote does not have; with no base ref, only the head commit.
  const changed = git(repo, base ? ['diff', '--name-only', `${base}...${head.value}`] : ['show', '--name-only', '--format=', head.value]);
  if (!changed.ok) return err(`git diff: ${changed.error}`);
  const inCommit = changed.value.split('\n').filter(Boolean).map(norm);
  const claimed = claimedPaths.map(norm);
  const pointer = checkPointer(claimedResult, o.pointer, o.env ?? process.env);
  const pr = checkPr(o.prBody);
  if (!pr.ok) return err(pr.error);

  const reviewedHeadMatches = head.value === reviewed.value;
  const pathsClaimedNotInCommit = bounded(claimed.filter((p) => !inCommit.includes(p)));
  const pathsInCommitNotClaimed = bounded(inCommit.filter((p) => !claimed.includes(p)));
  const clean = status.value === '';
  const aheadOfReviewed = Number(ahead.value);
  const prOk = pr.value.every((f) => f.ok);
  const report = {
    clean, head: head.value, reviewedHeadMatches, aheadOfReviewed, pathsClaimedNotInCommit, pathsInCommitNotClaimed,
    pointerMatchesFile: pointer.match, prBodyFields: pr.value, pushRef: `${remote} HEAD:refs/heads/${branch}`,
    ready: clean && reviewedHeadMatches && aheadOfReviewed === 0 && pathsClaimedNotInCommit.length === 0
      && pathsInCommitNotClaimed.length === 0 && pointer.match && prOk,
  };
  if (pointer.problem) report.pointerProblem = pointer.problem;
  // Checks the caller did not ask for; `ready` does not cover them.
  const unchecked = [];
  if (!o.prBody) unchecked.push('prBody');
  if (!o.pointer) unchecked.push('pointer');
  if (unchecked.length) report.unchecked = unchecked;
  if (!base) report.note = `no ${remote} base ref; compared the head commit only`;
  return ok(report);
}

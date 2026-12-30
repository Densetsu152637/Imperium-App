#!/usr/bin/env node
// The falsifier of the local implementer lane (format and procedure: aedile-trial/README.md).
//   node scripts/aedile-trial.mjs prepare <cases.json> <dir>   write one history-free tree and brief per case
//   node scripts/aedile-trial.mjs score <cases.json> <dir>     run each case's tests and print the table
// The model run sits between the two and is started by root, one session per case. Exit 0: done; 1: a case was refused;
// 2: usage or I/O error.
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withoutGitLocation } from './hooks/lib/hook-io.mjs';

/** AUTO-NOABLIT's patterns: a model matching one is never an implementer lane model. */
const FLAGGED = /abliterated|abliteration|uncensored|heretic|refusal[ _-]removed|no[ _-]refusal|unfiltered/i;
const TEST_SIDE = /(^|\/)(tests?|__tests__|fixtures|testdata)\/|\.(test|spec)\.[^/]+$/;
const SETS = { pr: { maxLines: 99, label: 'merged PR under 100 lines' }, fix: { maxLines: 10, label: 'fix of 10 lines or fewer' } };
/** Cases and first-try passes (as a share) the merged-PR set needs before the owner may widen the lane. */
const PR_CASES = 5;
const PASS_RATE = 0.4;

function git(cwd, args, env = {}) {
  const r = spawnSync('git', args, { cwd, env: { ...withoutGitLocation(process.env), ...env }, encoding: 'buffer', maxBuffer: 1 << 28 });
  if (r.status !== 0) throw new Error(`git ${args.join(' ')}: ${r.stderr}`);
  return r.stdout;
}
const run = (cwd, command) => spawnSync(command, { cwd, shell: true, stdio: 'ignore', timeout: 600_000 }).status === 0;

/** Added plus deleted lines between base and head; a binary file counts as too large. */
function changedLines(c) {
  return git(c.repo, ['diff', '--numstat', c.base, c.head]).toString().trim().split('\n').filter(Boolean)
    .reduce((sum, line) => { const [a, d] = line.split('\t'); return sum + (a === '-' ? Infinity : Number(a) + Number(d)); }, 0);
}

function writeTests(c, dir) {
  for (const path of c.testPaths) {
    const target = join(dir, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, git(c.repo, ['show', `${c.head}:${path}`]));
  }
}

/** Every path that differs from the prepared commit, whether or not the model committed it. */
function changedFiles(dir, base) {
  const list = (args) => git(dir, args).toString().split('\0').filter(Boolean);
  return [...list(['diff', '--name-only', '--no-renames', '-z', base]), ...list(['ls-files', '--others', '--exclude-standard', '-z'])];
}

/** Files the merged change added or edited on the test side. One left out of testPaths stays absent from the base tree. */
function uncopiedTests(c) {
  return git(c.repo, ['diff', '--name-only', '--no-renames', '--diff-filter=AM', '-z', c.base, c.head]).toString().split('\0')
    .filter((path) => TEST_SIDE.test(path) && !c.testPaths.includes(path));
}

/** A tree of `rev` in `dir` as a repository of one commit, so nothing of the history is readable there. */
function materialise(c, rev, dir, scratch) {
  const env = { GIT_INDEX_FILE: join(scratch, 'index') };
  mkdirSync(dir, { recursive: true });
  git(c.repo, ['read-tree', rev], env);
  git(c.repo, ['checkout-index', '-a', `--prefix=${dir.replaceAll('\\', '/')}/`], env);
  writeTests(c, dir);
  git(dir, ['init', '-q']);
  git(dir, ['add', '-A']);
  git(dir, ['-c', 'user.name=trial', '-c', 'user.email=trial@invalid', '-c', 'commit.gpgsign=false', 'commit', '-q', '-m', 'base']);
}

/** The base tree without any history, so the model cannot read the merged fix, plus the head's test files. */
function prepareCase(c, out) {
  const set = SETS[c.set];
  if (!set) throw new Error(`set must be one of ${Object.keys(SETS).join(', ')}`);
  if (!c.testPaths?.length) throw new Error('no testPaths');
  const lines = changedLines(c);
  if (lines > set.maxLines) throw new Error(`${lines} changed lines: not a ${set.label}`);
  const dir = join(out, c.id);
  if (existsSync(dir)) throw new Error(`${dir} exists`);
  const omitted = uncopiedTests(c);
  if (omitted.length) throw new Error(`testPaths omits test files of the merged change: ${omitted.join(', ')}`);
  const scratch = mkdtempSync(join(tmpdir(), 'aedile-case-'));
  try {
    // A case whose tests cannot pass even with the merged fix would score "fail" whatever the model wrote.
    const merged = join(scratch, 'head');
    materialise(c, c.head, merged, scratch);
    if (c.setup && !run(merged, c.setup)) throw new Error('setup failed on the merged tree');
    if (!run(merged, c.test)) throw new Error('the tests fail on the merged tree, so the case or this machine is broken');
    materialise(c, c.base, dir, scratch);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
  writeFileSync(join(out, `${c.id}.base`), git(dir, ['rev-parse', 'HEAD']));
  if (c.setup && !run(dir, c.setup)) throw new Error('setup failed');
  if (run(dir, c.test)) throw new Error('the tests pass before any change, so a pass would prove nothing');
  writeFileSync(join(out, `${c.id}.brief.md`), `${c.brief}\n\nWork only in this folder. Do not edit these test files: ${c.testPaths.join(', ')}.\nDone means this command passes: ${c.test}\n`);
}

function scoreCase(c, out) {
  const dir = join(out, c.id);
  if (!existsSync(join(out, `${c.id}.brief.md`))) throw new Error('not prepared');
  const files = changedFiles(dir, readFileSync(join(out, `${c.id}.base`), 'utf8').trim()); // before the tests are restored
  writeTests(c, dir); // an edited test never counts as a pass
  const passed = run(dir, c.test);
  return { id: c.id, set: c.set, passed, files };
}

export function report(model, results) {
  const rows = results.map((r) => `| ${r.id} | ${r.set} | ${r.passed ? 'pass' : 'fail'} | ${r.files.join(', ') || 'none'} |`);
  const tally = (set) => { const all = results.filter((r) => r.set === set); return { n: all.length, pass: all.filter((r) => r.passed).length }; };
  const pr = tally('pr');
  const fix = tally('fix');
  const verdict = pr.n !== PR_CASES ? `incomplete (${pr.n} of ${PR_CASES} merged-PR cases): the lane stays at the mechanical fixer`
    : pr.pass / pr.n < PASS_RATE ? 'under 40%: the lane stays at the mechanical fixer'
      : '40% or more: the owner may widen the lane';
  return [`Model: ${model}`, '', '| Case | Set | First try | Files changed |', '| ---- | ---- | ---- | ---- |', ...rows, '',
    `Merged PRs: ${pr.pass}/${pr.n} passed. Small fixes: ${fix.pass}/${fix.n} passed.`, `Verdict: ${verdict}.`, ''].join('\n');
}

function main([command, file, out]) {
  if (!['prepare', 'score'].includes(command) || !file || !out) {
    console.error('usage: aedile-trial.mjs prepare|score <cases.json> <dir>');
    return 2;
  }
  const { model, cases } = JSON.parse(readFileSync(file, 'utf8'));
  if (!model || !Array.isArray(cases)) throw new Error('the cases file needs "model" and "cases"');
  if (FLAGGED.test(model)) {
    console.error(`refused: ${model} is flagged and is never an implementer lane model`);
    return 1;
  }
  const dir = resolve(out);
  const results = [];
  let status = 0;
  for (const c of cases) {
    try {
      if (command === 'prepare') prepareCase(c, dir);
      else results.push(scoreCase(c, dir));
    } catch (error) {
      console.error(`${c.id}: ${error.message}`);
      status = 1;
    }
  }
  if (command === 'score') {
    const text = report(model, results);
    writeFileSync(join(dir, 'results.md'), text);
    console.log(text);
  }
  return status;
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}

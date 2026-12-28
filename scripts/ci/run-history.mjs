// Reads the history of CI runs through `gh` (read only) and parses job logs. Shared by
// base-faults.mjs and red-runs.mjs. Answers are cached in the directory given with --cache, so a
// second report over the same window reads the same records.
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

// GitHub answers a long series of reads with a passing 502 now and then: tried three times.
export function gh(args) {
  for (let attempt = 1; ; attempt++) {
    try {
      return execFileSync('gh', args, { encoding: 'utf8', maxBuffer: 512 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] });
    } catch (error) {
      if (attempt >= 3 || !/HTTP 5\d\d/.test(String(error.stderr))) throw error;
    }
  }
}

function cached(cache, name, read) {
  if (!cache) return read();
  const file = path.join(cache, name);
  if (fs.existsSync(file)) return fs.readFileSync(file, 'utf8');
  const text = read();
  fs.mkdirSync(cache, { recursive: true });
  fs.writeFileSync(file, text);
  return text;
}

const jsonLines = (text) => text.split('\n').filter(Boolean).map((line) => JSON.parse(line));

export function days(since, until) {
  const list = [];
  for (let day = new Date(`${since}T00:00:00Z`); day <= new Date(`${until}T00:00:00Z`); day.setUTCDate(day.getUTCDate() + 1)) {
    list.push(day.toISOString().slice(0, 10));
  }
  return list;
}

// One query per day: GitHub returns at most 1000 runs for a filtered query.
export function ciRuns({ repo, since, until, cache }) {
  return days(since, until).flatMap((day) =>
    jsonLines(cached(cache, `runs-${day}.jsonl`, () =>
      gh(['api', '--paginate', `repos/${repo}/actions/workflows/ci.yml/runs?created=${day}&per_page=100`, '--jq',
        '.workflow_runs[] | {id, event, head_branch, head_sha, conclusion, run_attempt, created_at, run_started_at, updated_at} | @json']))));
}

// Small pages: GitHub fails a page of 100 for a run with several attempts.
export function runJobs({ repo, run, cache }) {
  return jsonLines(cached(cache, `jobs-${run}.jsonl`, () =>
    gh(['api', '--paginate', `repos/${repo}/actions/runs/${run}/jobs?filter=all&per_page=30`, '--jq',
      '.jobs[] | {id, name, conclusion, run_attempt, started_at, completed_at, steps: [.steps[]? | {name, conclusion}]} | @json'])));
}

// The log of a job's failed steps. Empty when GitHub has none (a job that never ran a step), null
// when it could not be read (rate limit, network, run still in progress); the caller counts both.
// Neither is cached, so a later report asks again.
export function jobLog({ repo, job, cache, read = gh }) {
  const file = cache && path.join(cache, `log-${job}.txt`);
  if (file && fs.existsSync(file) && fs.statSync(file).size > 0) return fs.readFileSync(file, 'utf8');
  let text;
  try {
    text = read(['run', 'view', '--repo', repo, '--job', String(job), '--log-failed']);
  } catch (error) {
    const said = String(error.stderr ?? error.message);
    if (/log not found|HTTP 410/i.test(said)) return '';
    console.error(`log of job ${job} not read: ${said.trim().split('\n')[0]}`);
    return null;
  }
  if (file && text) {
    fs.mkdirSync(cache, { recursive: true });
    fs.writeFileSync(file, text);
  }
  return text;
}

// Whether `older` is an ancestor of `newer`. git answers only with 0 or 1; any other status (128:
// a commit this clone lacks) is no answer, so the commits are fetched once and then it fails.
export function isAncestor(older, newer, git = (...args) => spawnSync('git', args, { encoding: 'utf8' })) {
  const ask = () => git('merge-base', '--is-ancestor', older, newer);
  let done = ask();
  if (done.status !== 0 && done.status !== 1) {
    for (const sha of [older, newer]) {
      if (git('cat-file', '-e', `${sha}^{commit}`).status !== 0) git('fetch', '--quiet', 'origin', sha);
    }
    done = ask();
  }
  if (done.status === 0 || done.status === 1) return done.status === 0;
  const missing = [older, newer].filter((sha) => git('cat-file', '-e', `${sha}^{commit}`).status !== 0);
  throw new Error(`cannot compare ${older} with ${newer}${missing.length ? `: ${missing.join(', ')} is not in this clone, fetch it first` : `: git exited ${done.status}`}`);
}

export function annotations({ repo, job, cache }) {
  return jsonLines(cached(cache, `notes-${job}.jsonl`, () =>
    gh(['api', `repos/${repo}/check-runs/${job}/annotations`, '--jq', '.[] | {message} | @json'])))
    .map((note) => note.message);
}

// Strips the job and step columns, the timestamp and colours from a log.
export function logLines(log) {
  return log.split(/\r?\n/).map((line) =>
    line
      .replace(/^[^\t]*\t[^\t]*\t/, '')
      .replace(/^\uFEFF?\d{4}-\d\d-\d\dT[\d:.]+Z ?/, '')
      // Colours, raw or as `gh` prints them (caret and bracket in place of the escape byte).
      // eslint-disable-next-line no-control-regex
      .replace(/(?:\x1b|\^\[)\[[0-9;]*m/g, ''));
}

const slashes = (text) => text.replace(/\\/g, '/');
const squeeze = (text) => text.replace(/\s+/g, ' ').trim();
// A path inside the repository, whatever the runner checked it out under.
export const repoPath = (file) => slashes(file).replace(/^.*?\/(?:Imperium-App\/){2}/, '');

// The failures a log names: compiler and clippy diagnostics, formatting differences, Rust tests,
// TypeScript errors and Vitest tests. Each is {check, code, path, span}; line numbers are left out,
// so the same fault at a moved line keeps its key.
export function diagnostics(log) {
  const lines = logLines(log);
  const found = [];
  let program = '';
  let listing = false;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    let match;
    if ((match = line.match(/^(error|warning)(?:\[(E\d+)\])?: (.*)$/))) {
      let file = '';
      const code = match[2] ?? '';
      let lint = '';
      const span = [];
      let spanEnded = false;
      for (let j = i + 1; j < Math.min(i + 60, lines.length); j++) {
        const next = lines[j];
        if (/^(error|warning)(\[E\d+\])?: /.test(next)) break;
        const at = next.match(/^\s*--> (.+?):\d+:\d+/);
        if (at && !file) file = repoPath(at[1]);
        const url = next.match(/rust-clippy\/[^#\s]*#(\w+)|clippy\.rust-lang\.org\/[^#\s]*#(\w+)/);
        if (url) lint = url[1] ?? url[2];
        const source = next.match(/^\s*\d+\s*\| ?(.*)$/);
        if (source && !spanEnded) span.push(source[1].replace(/^[/|]\s/, ''));
        if (/^\s*= |^help:/.test(next)) spanEnded = true;
      }
      if (file) {
        found.push({ check: lint ? 'clippy' : 'rustc', code: lint || code || squeeze(match[3]), path: file, span: squeeze(span.join(' ')) });
      }
    } else if ((match = line.match(/^Diff in (.+?):\d+:?$/) ?? line.match(/^Diff in (.+) at line \d+:$/))) {
      const changed = [];
      for (let j = i + 1; j < lines.length && /^[-+ ]/.test(lines[j]); j++) {
        if (lines[j].startsWith('-')) changed.push(lines[j].slice(1));
      }
      found.push({ check: 'fmt', code: 'unformatted', path: repoPath(match[1]), span: squeeze(changed.join(' ')) });
    } else if ((match = line.match(/^\s*Running (?:unittests )?(\S+)/))) {
      program = slashes(match[1]);
    } else if ((match = line.match(/^\s*Doc-tests (\S+)/))) {
      program = `doc-tests ${match[1]}`;
    } else if (line === 'failures:') {
      listing = true;
    } else if (listing && (match = line.match(/^ {4}(\S+)$/))) {
      found.push({ check: 'test', code: match[1], path: program, span: '' });
    } else if (line.startsWith('test result: ')) {
      listing = false;
    } else if ((match = line.match(/^(\S+?)\(\d+,\d+\): error (TS\d+): (.*)$/))) {
      found.push({ check: 'tsc', code: match[2], path: repoPath(match[1]), span: squeeze(match[3]) });
    } else if ((match = line.match(/^ FAIL +(\S+\.[cm]?[jt]sx?) > (.+)$/))) {
      found.push({ check: 'vitest', code: squeeze(match[2]), path: slashes(match[1]), span: '' });
    }
  }
  return [...new Map(found.map((d) => [keyOf(d), d])).values()];
}

export const keyOf = (d) => [d.check, d.code, d.path, d.span].join(' | ');

// --name value pairs; a flag without a value is true.
export function options(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    if (!argv[i].startsWith('--')) throw new Error(`unexpected argument: ${argv[i]}`);
    const value = argv[i + 1] && !argv[i + 1].startsWith('--') ? argv[++i] : true;
    out[argv[i - (value === true ? 0 : 1)].slice(2)] = value;
  }
  return out;
}

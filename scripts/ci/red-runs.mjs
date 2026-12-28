#!/usr/bin/env node
// Classifies the red CI runs of release trains (pushes to train/** and pull requests from
// release/*), and says which of them a run on a maintainer's Windows computer could have shown
// first (docs/11, "A red release train"). Reads GitHub through `gh`; changes nothing.
//   node scripts/ci/red-runs.mjs --since 2026-12-01 --until 2026-12-28 [--repo owner/name]
//     [--cache <dir>] [--markdown]
import { pathToFileURL } from 'node:url';
import { annotations, ciRuns, diagnostics, gh, isAncestor, jobLog, keyOf, options, runJobs } from './run-history.mjs';

export const CLASSES = ['candidate', 'flake', 'infrastructure', 'timed-out or cancelled leg'];

const TIMEOUT = /exceeded the maximum execution time/i;
const INFRASTRUCTURE =
  /lost communication with the server|received a shutdown signal|No space left on device|was not acquired by Runner|hosted runner (encountered|lost)|Failed to (download|resolve) action|Service Unavailable|internal server error/i;
const SETUP = /^(Set up job|Post |Complete job|Run actions\/(checkout|cache|setup-)|Run dtolnay|Run Swatinem|Run astral-sh|Run pnpm\/)/;

export const gateJob = (name) => /^(CI gate|stable[- ]markers)/i.test(name);
export const red = (job) => !gateJob(job.name) && ['failure', 'timed_out', 'cancelled'].includes(job.conclusion);

// job: {name, conclusion, steps}. passed: the same job succeeded on the same commit.
// Returns a class, or null for a job that was only cancelled (superseded or stopped with its run).
export function classifyJob(job, { notes = [], passed = false } = {}) {
  const text = notes.join('\n');
  if (job.conclusion === 'timed_out' || TIMEOUT.test(text)) return 'timed-out or cancelled leg';
  if (INFRASTRUCTURE.test(text)) return 'infrastructure';
  if (job.conclusion === 'cancelled') return null;
  if (passed) return 'flake';
  const failed = (job.steps ?? []).filter((step) => step.conclusion === 'failure');
  if (failed.length && failed.every((step) => SETUP.test(step.name))) return 'infrastructure';
  return 'candidate';
}

export const runClass = (classes) => CLASSES.find((name) => classes.includes(name)) ?? null;

// Jobs tied to Linux by what they test (a container image, the Linux desktop session, kernel
// confinement, D-Bus): a Windows computer cannot run them.
const LINUX_BOUND = /presence e2e \(linux\)|^(server image|confine|sandbox|limits-dbus)/i;

// Whether the Windows computer would have shown this failing job before the push: true, false, or
// null when the records do not say. `windows` holds the keys of the failures the run's Windows legs
// name; `windowsPassed` says that the Windows leg of the same job passed in this run. "No" needs a
// reason; a failure nobody parsed is not one. True is an upper bound: a Windows leg is taken to
// reproduce, although some failures depend on the hosted runner itself.
export function reproducible({ name, cls, failures }, windows, windowsPassed = false) {
  if (cls !== 'candidate') return { yes: false, why: cls ?? 'cancelled' };
  if (/macos/i.test(name)) return { yes: false, why: 'macOS' };
  if (/windows/i.test(name)) return { yes: true, why: 'Windows leg' };
  if (/^(docs|workflows|web( |$)|python|deny|source)/i.test(name)) return { yes: true, why: 'same scripts run on Windows' };
  if (/^web-e2e/i.test(name)) return { yes: true, why: 'Playwright against a fake daemon runs on Windows' };
  if (/^lint/i.test(name)) {
    return failures.some((f) => /linux|unix|macos/i.test(f.path))
      ? { yes: false, why: 'code built on Unix only' }
      : { yes: true, why: 'format, clippy or protocol check' };
  }
  if (failures.length && failures.every((f) => windows.has(keyOf(f)))) return { yes: true, why: 'the Windows leg failed the same' };
  if (LINUX_BOUND.test(name)) return { yes: false, why: 'needs Linux' };
  if (!failures.length) return { yes: null, why: 'no failure parsed' };
  if (windowsPassed) return { yes: false, why: 'the Windows leg passed' };
  return { yes: null, why: 'no Windows leg ran it to the end' };
}

// The name of the Windows leg of a matrix job: `limits (ubuntu-22.04)` to `limits (windows-latest)`.
export const windowsLeg = (name) => name.replace(/\((ubuntu|macos)[^)]*\)$/i, '(windows-latest)');

export const share = (part, whole) => (whole ? `${part}/${whole} (${Math.round((100 * part) / whole)}%)` : `0/0`);

const isTrain = (run) =>
  (run.event === 'push' && run.head_branch.startsWith('train/'))
  || (run.event === 'pull_request' && run.head_branch.startsWith('release/'));

export function collect({ repo, since, until, cache }) {
  const runs = ciRuns({ repo, since, until, cache }).filter(isTrain);
  const jobsOf = new Map();
  const jobs = (run) => {
    if (!jobsOf.has(run.id)) jobsOf.set(run.id, runJobs({ repo, run: run.id, cache }));
    return jobsOf.get(run.id);
  };
  const passedOn = (sha, name) =>
    runs.filter((other) => other.head_sha === sha).some((other) => jobs(other).some((j) => j.name === name && j.conclusion === 'success'));
  const rows = [];
  let superseded = 0;
  let unread = 0;
  for (const run of runs) {
    // A run that passed at a later attempt still had a red one.
    if (run.conclusion === 'skipped' || (run.conclusion === 'success' && run.run_attempt < 2)) continue;
    const checked = jobs(run).filter(red).map((job) => {
      const notes = annotations({ repo, job: job.id, cache });
      const cls = classifyJob(job, { notes, passed: job.conclusion === 'failure' && passedOn(run.head_sha, job.name) });
      let failures = [];
      if (cls === 'candidate' || cls === 'flake') {
        const log = jobLog({ repo, job: job.id, cache });
        if (!log) unread++;
        failures = diagnostics(log ?? '');
      }
      return { name: job.name, cls, failures };
    }).filter((job) => job.cls);
    const cls = runClass(checked.map((job) => job.cls));
    if (!cls) {
      if (run.conclusion === 'cancelled') superseded++;
      continue;
    }
    const windows = new Set(checked.filter((j) => /windows/i.test(j.name)).flatMap((j) => j.failures.map(keyOf)));
    rows.push({
      id: run.id, branch: run.head_branch, sha: run.head_sha, day: run.created_at.slice(0, 10), cls,
      // Attempts of one job that failed the same way are listed once.
      checks: [...new Map(checked.map((job) => ({ ...job, repro: reproducible(job, windows, jobs(run).some((j) => j.name === windowsLeg(job.name) && j.name !== job.name && j.conclusion === 'success')) }))
        .map((job) => [`${job.name} ${job.repro.why}`, job])).values()],
    });
  }
  return { runs, rows, superseded, unread };
}

// A landed train is a merged release pull request, or a train push without a release version in its
// name whose commit is on a base branch.
export function landedTrains(runs, mergedReleases, onBase) {
  const own = runs.filter((run) => run.event === 'push' && !/release-\d/.test(run.head_branch) && onBase(run.head_sha));
  return mergedReleases.length + new Set(own.map((run) => run.head_branch)).size;
}

export function report({ runs, rows, superseded, unread = 0 }, landed, markdown) {
  const out = [];
  const counts = CLASSES.map((name) => `${name} ${rows.filter((r) => r.cls === name).length}`);
  // `shown`: every check reproduces. `upper` also counts a run whose open checks are unknown.
  const shown = (list) => share(list.filter((checks) => checks.every((c) => c.repro.yes === true)).length, list.length);
  const upper = (list) => share(list.filter((checks) => checks.every((c) => c.repro.yes !== false)).length, list.length);
  const all = rows.map((r) => r.checks);
  // macOS never blocks a merge or release, so the second figures leave its legs out.
  const gating = all.map((checks) => checks.filter((c) => !/macos/i.test(c.name))).filter((checks) => checks.length);
  const tests = rows.flatMap((r) => [...new Set(r.checks.flatMap((c) => c.failures).filter((f) => f.check === 'test').map(keyOf))]
    .map((key) => ({ windows: r.checks.some((c) => /windows/i.test(c.name) && c.failures.some((f) => keyOf(f) === key)) })));
  out.push(`- Train runs: ${runs.length}; failed: ${rows.length}; cancelled with no failed or timed-out job (superseded, not counted): ${superseded}.`);
  out.push(`- Classes: ${counts.join(', ')}.`);
  out.push(`- Landed trains: ${landed}; train runs per landed train: ${landed ? (runs.length / landed).toFixed(1) : 'n/a'}.`);
  out.push(`- Failed runs whose every failing check reproduces on the Windows computer: ${shown(all)}; counting unknown checks as reproducing (upper bound): ${upper(all)}.`);
  out.push(`- The same with macOS legs left out (runs that had only macOS failures drop): ${shown(gating)}; upper bound: ${upper(gating)}.`);
  // web-e2e is only assumed to reproduce: nobody has run its failures on Windows.
  const unproven = gating.map((checks) => checks.map((c) =>
    (/^web-e2e/i.test(c.name) && c.repro.yes ? { ...c, repro: { ...c.repro, yes: null } } : c)));
  out.push(`- The same without macOS legs and without taking web-e2e to reproduce: ${shown(unproven)}.`);
  out.push(`- Failing tests (counted once per run) that failed on the Windows leg: ${share(tests.filter((t) => t.windows).length, tests.length)}.`);
  out.push(`- Job logs that could not be read (their failures count as none parsed): ${unread}.`);
  out.push('');
  if (markdown) {
    out.push('| Day | Run | Branch | Class | Checks (reproduces on Windows: yes, no or unknown, why) |', '| --- | --- | --- | --- | --- |');
  }
  for (const row of [...rows].sort((a, b) => a.day.localeCompare(b.day) || a.id - b.id)) {
    const checks = row.checks.map((c) => `${c.name}: ${c.repro.yes === null ? 'unknown' : c.repro.yes ? 'yes' : 'no'} (${c.repro.why})`).join('; ');
    out.push(markdown
      ? `| ${row.day} | ${row.id} | ${row.branch} | ${row.cls} | ${checks} |`
      : [row.day, row.id, row.branch, row.cls, checks].join('\t'));
  }
  return out.join('\n');
}

function main(argv) {
  const opt = options(argv);
  if (!opt.since || !opt.until) throw new Error('--since and --until (YYYY-MM-DD) are required');
  const repo = opt.repo ?? 'Densetsu152637/Imperium-App';
  const collected = collect({ repo, since: opt.since, until: opt.until, cache: opt.cache });
  const merged = gh(['api', '--paginate', `repos/${repo}/pulls?state=closed&per_page=100`, '--jq',
    `.[] | select(.merged_at != null and .merged_at >= "${opt.since}" and (.head.ref | startswith("release/"))) | .head.ref`])
    .split('\n').filter(Boolean);
  const onBase = (sha) => ['origin/experimental', 'origin/main']
    .some((base) => isAncestor(sha, base));
  console.log(report(collected, landedTrains(collected.runs, merged, onBase), opt.markdown));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main(process.argv.slice(2));

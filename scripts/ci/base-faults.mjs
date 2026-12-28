#!/usr/bin/env node
// Finds faults of the base branch among the failing checks of other branches (docs/11, "A fault of
// the base branch"). A failure is keyed by check, diagnostic code or test id, path and normalised
// span text, never by the base tree; a key seen on two or more unrelated branches is a base fault.
//   node scripts/ci/base-faults.mjs --since 2026-12-23 --until 2026-12-27 [--repo owner/name]
//     [--cache <dir>] [--open] [--fix <sha>] [--fix-green <ISO time>] [--fix-merged <ISO time>] [--json]
// --open: only branches with an open pull request. --fix: list the open pull request branches that
// lack that commit. --fix-green: when the fix first passed CI; runs started after it are counted.
// --fix-merged: when the fix reached the base branches update from; only runs started after that
// could the procedure have avoided.
import { pathToFileURL } from 'node:url';
import { ciRuns, diagnostics, gh, isAncestor, jobLog, keyOf, options, runJobs } from './run-history.mjs';

const BASES = /^(experimental|main|release\/.*|train\/.*)$/;

// Branches that are not stacked on one another: a branch whose failing head contains another's
// failing head shares its code, so the two count once.
export function unrelated(sightings, isAncestor) {
  // Union of branches: each distinct head of each branch is compared once.
  const parent = new Map();
  const root = (branch) => {
    let node = branch;
    while (parent.get(node) !== node) node = parent.get(node);
    return node;
  };
  const heads = [...new Map(sightings.filter((s) => !BASES.test(s.branch))
    .map((s) => [`${s.branch} ${s.sha}`, s])).values()];
  for (const head of heads) parent.set(head.branch, head.branch);
  for (let i = 0; i < heads.length; i++) {
    for (let j = i + 1; j < heads.length; j++) {
      const a = root(heads[i].branch);
      const b = root(heads[j].branch);
      if (a !== b && heads[i].sha !== heads[j].sha
        && (isAncestor(heads[i].sha, heads[j].sha) || isAncestor(heads[j].sha, heads[i].sha))) parent.set(b, a);
    }
  }
  const groups = new Map();
  for (const head of heads) {
    const name = root(head.branch);
    if (!groups.has(name)) groups.set(name, []);
    groups.get(name).push(head);
  }
  return [...groups.values()];
}

// failures: {run, branch, sha, started, key, check, code}. One fault per check and code (and path
// and span for a test or a compile error), since one bad base commit trips a lint in many places.
export function baseFaults(failures, isAncestor = () => false) {
  const byFault = new Map();
  for (const failure of failures) {
    const fault = failure.check === 'clippy' ? `clippy | ${failure.code}` : failure.key;
    if (!byFault.has(fault)) byFault.set(fault, []);
    byFault.get(fault).push(failure);
  }
  return [...byFault].flatMap(([fault, sightings]) => {
    const groups = unrelated(sightings, isAncestor);
    // A clippy code alone is no identity: at least one exact key must be shared by two groups.
    const group = new Map(groups.flatMap((heads, at) => heads.map((head) => [head.branch, at])));
    const seen = new Map();
    for (const s of sightings) {
      if (!group.has(s.branch)) continue;
      if (!seen.has(s.key)) seen.set(s.key, new Set());
      seen.get(s.key).add(group.get(s.branch));
    }
    if (![...seen.values()].some((set) => set.size >= 2)) return [];
    return [{
      fault,
      branches: [...new Set(sightings.map((s) => s.branch).filter((b) => !BASES.test(b)))].sort(),
      unrelated: groups.length,
      keys: [...new Set(sightings.map((s) => s.key))].sort(),
      runs: [...new Map(sightings.map((s) => [s.run, { run: s.run, branch: s.branch, sha: s.sha, started: s.started }])).values()],
    }];
  }).sort((a, b) => b.unrelated - a.unrelated || a.fault.localeCompare(b.fault));
}

// Red runs of a fault: those started after the fix was first green, and those the procedure could
// have avoided. Writers update only from a base that has the fix, so an avoidable run is one of a
// branch other than a base, started after the fix was merged, whose head lacked it. `ifMergedAtGreen`
// is the same count had the fix been merged the moment it was green.
export function avoided(fault, { green, merged }, containsFix) {
  const lacking = (since) => fault.runs.filter((r) => r.started > since && !BASES.test(r.branch) && !containsFix(r.sha)).length;
  return {
    runs: fault.runs.length,
    ...(green ? { afterGreen: fault.runs.filter((r) => r.started > green).length, ifMergedAtGreen: lacking(green) } : {}),
    ...(merged ? { avoidable: lacking(merged) } : {}),
  };
}

const asked = new Map();
function ancestor(older, newer) {
  const pair = `${older} ${newer}`;
  if (!asked.has(pair)) asked.set(pair, isAncestor(older, newer));
  return asked.get(pair);
}

function main(argv) {
  const opt = options(argv);
  const repo = opt.repo ?? 'Densetsu152637/Imperium-App';
  if (!opt.since || !opt.until) throw new Error('--since and --until (YYYY-MM-DD) are required');
  const cache = opt.cache;
  const open = opt.open || opt.fix
    ? gh(['api', '--paginate', `repos/${repo}/pulls?state=open&per_page=100`, '--jq',
      '.[] | {number, headRefName: .head.ref, headRefOid: .head.sha} | @json'])
      .split('\n').filter(Boolean).map((line) => JSON.parse(line))
    : [];
  const failures = [];
  let unkeyed = 0;
  let unread = 0;
  for (const run of ciRuns({ repo, since: opt.since, until: opt.until, cache })) {
    if (run.conclusion === 'success' || run.conclusion === 'skipped') continue;
    if (opt.open && !open.some((pr) => pr.headRefName === run.head_branch)) continue;
    for (const job of runJobs({ repo, run: run.id, cache })) {
      if (job.conclusion !== 'failure' || job.name.startsWith('CI gate')) continue;
      const log = jobLog({ repo, job: job.id, cache });
      if (!log) unread++;
      const found = diagnostics(log ?? '');
      if (log && !found.length) unkeyed++;
      for (const d of found) {
        failures.push({ run: run.id, branch: run.head_branch, sha: run.head_sha, started: run.created_at, key: keyOf(d), ...d });
      }
    }
  }
  const faults = baseFaults(failures, ancestor).map((fault) => ({
    ...fault,
    ...(opt['fix-green'] || opt['fix-merged']
      ? { counts: avoided(fault, { green: opt['fix-green'], merged: opt['fix-merged'] }, (sha) => Boolean(opt.fix) && ancestor(opt.fix, sha)) }
      : {}),
  }));
  const lacking = opt.fix ? open.filter((pr) => !BASES.test(pr.headRefName) && !ancestor(opt.fix, pr.headRefOid)) : [];
  if (opt.json) {
    console.log(JSON.stringify({ faults, unkeyed, unread, lacking }, null, 2));
    return;
  }
  console.log(`${faults.length} base fault(s); ${unkeyed} failed job(s) name no diagnostic or test; ${unread} job log(s) could not be read.`);
  for (const fault of faults) {
    console.log(`\n${fault.fault}\n  ${fault.branches.length} branches (${fault.unrelated} unrelated), ${fault.runs.length} red runs, ${fault.keys.length} key(s)`);
    console.log(`  ${fault.branches.join(', ')}`);
    const { afterGreen, ifMergedAtGreen, avoidable } = fault.counts ?? {};
    if (afterGreen !== undefined) console.log(`  started after the fix was first green: ${afterGreen}; avoidable had it been merged then: ${ifMergedAtGreen}`);
    if (avoidable !== undefined) console.log(`  avoidable (started after the fix was merged, without it): ${avoidable}`);
  }
  if (opt.fix) {
    console.log(`\nOpen branches without ${opt.fix} (their writer updates them before the next push):`);
    for (const pr of lacking) console.log(`  #${pr.number} ${pr.headRefName}`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main(process.argv.slice(2));

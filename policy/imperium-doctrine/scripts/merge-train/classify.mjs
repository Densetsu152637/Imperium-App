// Pure decisions of the merge train: bisection halves, check-run classification and the provenance filter.

// Splits an ordered list into halves for bisection; the first half is the larger on an odd count.
export function halves(list) {
  const mid = Math.ceil(list.length / 2);
  return [list.slice(0, mid), list.slice(mid)];
}

// Classifies the check runs and workflow runs of one train head.
// Returns { state, failed, reason? } with state one of:
//   none     no run seen yet
//   pending  something incomplete, or a --require check not reported yet
//   green    at least one success, no failure, no infrastructure result, every required check successful
//   red      a check run failed (the only state that may trigger bisection)
//   stopped  cancelled, action_required, stale, timed_out or startup_failure, or no success at all: an infrastructure
//            problem, never red, never bisected
// `runs` and `wfRuns` entries are { name, status, conclusion }.
export const INFRA = ['cancelled', 'action_required', 'stale', 'timed_out', 'startup_failure'];
/** Classify check runs into a state (see the table above); `required` names checks that must be reported, `wfRuns` are workflow runs. */
export function classify(runs, required = [], wfRuns = []) {
  if (!runs.length && !wfRuns.length) return { state: 'none', failed: [] };
  const all = [...runs, ...wfRuns];
  const infra = all
    .filter((r) => r.status === 'completed' && INFRA.includes(r.conclusion))
    .map((r) => r.name + ': ' + r.conclusion);
  if (infra.length) return { state: 'stopped', failed: [], reason: 'infrastructure result: ' + infra.join(', ') };
  // With no completed infrastructure result, a check failure can go red while other runs are pending.
  const early = runs.filter((r) => r.status === 'completed' && r.conclusion === 'failure').map((r) => r.name);
  if (early.length) return { state: 'red', failed: [...new Set(early)] };
  if (all.some((r) => r.status !== 'completed')) return { state: 'pending', failed: [] };
  const missing = required.filter((n) => !runs.some((r) => r.name === n));
  if (missing.length) return { state: 'pending', failed: [], reason: `required check not reported: ${missing.join(', ')}` };
  const reqBad = required.filter((n) => !runs.some((r) => r.name === n && r.conclusion === 'success'));
  if (reqBad.length) return { state: 'stopped', failed: [], reason: `required check not successful: ${reqBad.join(', ')}` };
  if (!runs.some((r) => r.conclusion === 'success')) return { state: 'stopped', failed: [], reason: 'no check run succeeded (neutral or skipped only)' };
  const odd = all.filter((r) => !['success', 'neutral', 'skipped'].includes(r.conclusion)).map((r) => `${r.name}: ${r.conclusion}`);
  if (odd.length) return { state: 'stopped', failed: [], reason: `unrecognised result: ${odd.join(', ')}` };
  return { state: 'green', failed: [] };
}

// Provenance filter. `info` is { isCrossRepository, author: { login } } from gh. Returns null when the PR may join the
// train, else the refusal reason. Default: same-repository head and an author in o.allowAuthors (default: the owner).
export function provenance(info, o) {
  if (o.allowForks) return null;
  if (info.isCrossRepository) return 'refused: provenance (head is in a fork)';
  const allowed = (o.allowAuthors.length ? o.allowAuthors : [o.repo.split('/')[0]]).map((a) => a.toLowerCase());
  const author = String(info.author?.login || '').toLowerCase();
  if (!allowed.includes(author)) return `refused: provenance (author ${info.author?.login || 'unknown'} is not allowed)`;
  return null;
}

// Run phases of the merge train: preflight, admit, build a train, wait for checks, merge on green or bisect on red,
// clean up. The phases share one TrainState; `deps` ({ sh, tryRun, sleep }) defaults to the real ones and tests inject
// stubs.
import { classify, halves, provenance } from './classify.mjs';
import { log, realSh, realSleep, realTryRun } from './io.mjs';
import { makeMerger } from './merger.mjs';
import { retire } from '../retire/retire.mjs';

/**
 * Everything the phases share: options, process seams, the summary being built, the train branches this run made
 * (only these are ever cleaned up) and the merge step.
 * @typedef {object} TrainState
 */

/** Build the state for one run; touches nothing outside memory. */
function createState(o, deps) {
  const sh = deps.sh || realSh;
  const tryRun = deps.tryRun || realTryRun;
  const sleep = deps.sleep || realSleep;
  const summary = {
    repo: o.repo, base: o.base, dryRun: o.dryRun, merged: [], wouldMerge: [], dropped: [], culprits: [], notRun: [],
    stopped: null, error: null, outsideCode: o.allowForks ? 'train may contain code from forks or non-allowed authors (--allow-forks)' : null,
    trains: [], mergedHeads: {}, retired: null,
  };
  return {
    o,
    tryRun,
    sleep,
    summary,
    git: (...a) => sh('git', a, { cwd: o.checkout }),
    gitTry: (...a) => tryRun('git', a, { cwd: o.checkout }),
    gh: (...a) => sh('gh', a),
    baseRef: `${o.remote}/${o.base}`,
    created: new Set(),
    seq: 0,
    admitted: [],
    startRef: null,
    startBranch: null,
    mergeAll: makeMerger({ o: { ...o, checkout: o.checkout }, tryRun, sleep, log, summary }),
  };
}

/** Refuse a non-worktree, dirty or mismatched checkout; fetch the base; remember where to switch back to. */
function preflight(st) {
  const { o, git, gitTry } = st;
  // Without a named gate one successful check lets the rest be skipped, so merging that way has to be asked for.
  if (!o.dryRun && !o.require.length && !o.anyCheck) throw new Error('name the gate with --require "<check>", or give --any-check to merge without one');
  if (git('rev-parse', '--is-inside-work-tree') !== 'true') throw new Error('--checkout is not a git worktree');
  if (git('status', '--porcelain')) throw new Error('refusing to run: the checkout is dirty');
  const remoteUrl = git('remote', 'get-url', o.remote);
  if (!remoteUrl.toLowerCase().includes(o.repo.toLowerCase())) {
    throw new Error(`remote ${o.remote} (${remoteUrl}) does not match --repo ${o.repo}`);
  }
  git('fetch', '--quiet', o.remote, o.base);
  st.startRef = git('rev-parse', 'HEAD');
  st.startBranch = gitTry('symbolic-ref', '--short', '-q', 'HEAD').out;
}

/** Delete a train branch this run made, locally and (unless a dry run) on the remote. */
export function deleteTrain(st, name) {
  const { o, gitTry, created } = st;
  if (!name.startsWith('train/') || !created.has(name)) throw new Error(`refusing to delete ${name}: not a train branch made by this run`);
  gitTry('switch', '--detach', st.baseRef);
  gitTry('branch', '-D', name);
  if (!o.dryRun) gitTry('push', o.remote, '--delete', `refs/heads/${name}`);
  created.delete(name);
}

/** Delete every train branch of this run and switch back to where the checkout started. */
function cleanup(st) {
  for (const b of [...st.created]) deleteTrain(st, b);
  if (st.startBranch) st.gitTry('switch', st.startBranch);
  else st.gitTry('switch', '--detach', st.startRef);
}

/** Record which PRs the run did not reach. */
function finish(st) {
  const { summary } = st;
  const done = new Set([...summary.merged, ...summary.wouldMerge, ...summary.culprits.map((c) => c.pr), ...summary.dropped.map((d) => d.pr)]);
  summary.notRun = st.o.prs.filter((n) => !done.has(n));
}

/**
 * With --retire, retire the worktrees whose head is a merged PR's head, in the same run that merged them. A retire
 * error is recorded in the summary and never fails the run; a retained worktree is listed with its reason.
 */
export function retireMerged(st) {
  const { o, summary, tryRun } = st;
  const heads = Object.values(summary.mergedHeads);
  if (!o.retire || o.dryRun || heads.length === 0) return;
  try {
    // The checkout the train ran in stays, whatever its head is.
    const r = retire(tryRun, { checkout: o.checkout, keep: [o.checkout], remote: o.remote, onlyHeads: new Set(heads), mergedHeads: new Set(heads), confirmedHeads: new Set(heads), useGh: false });
    summary.retired = r.ok ? r.value : { error: r.error };
  } catch (e) {
    summary.retired = { error: e.message };
  }
}

/** Admit the requested PRs: open, not draft, on the base and allowed by provenance; the rest are recorded as dropped. */
function admitPrs(st) {
  const { o, gh, summary } = st;
  for (const n of o.prs) {
    const info = JSON.parse(gh('pr', 'view', String(n), '--repo', o.repo, '--json', 'number,state,isDraft,baseRefName,headRefOid,isCrossRepository,author'));
    const why = info.state !== 'OPEN' ? `state ${info.state}` : info.isDraft ? 'draft' : info.baseRefName !== o.base ? `targets ${info.baseRefName}` : provenance(info, o);
    if (why) summary.dropped.push({ pr: n, reason: why });
    else st.admitted.push(n);
  }
}

/** Merge one PR head into the current train branch; returns its tested head SHA, or null when the PR was dropped. */
function addToTrain(st, n) {
  const { o, git, gitTry, gh, summary } = st;
  // Re-read the head: a PR may have moved since admission.
  const info = JSON.parse(gh('pr', 'view', String(n), '--repo', o.repo, '--json', 'state,isDraft,headRefOid'));
  if (info.state !== 'OPEN' || info.isDraft) {
    summary.dropped.push({ pr: n, reason: info.state !== 'OPEN' ? `state ${info.state}` : 'draft' });
    return null;
  }
  git('fetch', '--quiet', o.remote, `refs/pull/${n}/head`);
  const sha = git('rev-parse', 'FETCH_HEAD');
  if (sha !== info.headRefOid) {
    summary.dropped.push({ pr: n, reason: 'head moved while the train was built' });
    return null;
  }
  const m = gitTry('merge', '--no-ff', '--no-edit', '-m', `train: merge PR #${n}`, sha);
  if (!m.ok) {
    gitTry('merge', '--abort');
    if (git('status', '--porcelain')) git('reset', '--hard', 'HEAD');
    summary.dropped.push({ pr: n, reason: 'merge conflict with the base or an earlier PR in the train' });
    log(`PR #${n} conflicts; dropped from the train`);
    return null;
  }
  return sha;
}

/** `gh api` lines (one JSON object per line) as an array, or null when the call failed or returned nothing. */
const jsonLines = (r) => (r.ok && r.out ? r.out.split('\n').filter(Boolean).map((l) => JSON.parse(l)) : null);

/** Check runs and workflow runs of a head, classified. */
function pollChecks(st, sha) {
  const { o, tryRun } = st;
  const runs = jsonLines(tryRun('gh', ['api', `repos/${o.repo}/commits/${sha}/check-runs?per_page=100`, '--paginate', '--jq', '.check_runs[] | {name, status, conclusion}'])) || [];
  // Every workflow run for the head must be complete too, so a partial set of check runs never passes.
  const listed = tryRun('gh', ['api', `repos/${o.repo}/actions/runs?head_sha=${sha}&per_page=100`, '--paginate', '--jq', '.workflow_runs[] | {id, name, status, conclusion}']);
  // A query that failed says nothing about the runs, so it must not read as "there are none".
  if (!listed.ok) throw new Error(`could not list the workflow runs of ${sha}: ${listed.out.split('\n')[0]}`);
  const wfRuns = jsonLines(listed) || [];
  return { runs, wfRuns, c: classify(runs, o.require, wfRuns) };
}

/** Early red: stop the head's unfinished workflow runs before bisecting. A failed cancel is only logged. */
function cancelUnfinished(st, wfRuns) {
  for (const w of wfRuns.filter((x) => x.status !== 'completed' && x.id != null)) {
    const r = st.tryRun('gh', ['run', 'cancel', String(w.id), '--repo', st.o.repo]);
    if (!r.ok) log(`could not cancel run ${w.id}: ${r.out.split('\n')[0]}`);
  }
}

/** Poll the head's checks with backoff until green, red, stopped, no checks or timeout. */
async function waitForChecks(st, sha) {
  const { o, sleep } = st;
  const started = Date.now();
  let poll = o.pollSec * 1000;
  let lastKey = null;
  let stable = 0;
  for (;;) {
    const { runs, wfRuns, c } = pollChecks(st, sha);
    if (c.state === 'red') {
      cancelUnfinished(st, wfRuns);
      return { state: 'red', failed: c.failed };
    }
    if (c.state === 'stopped') return { state: 'stopped', failed: [], reason: c.reason };
    if (c.state === 'green') {
      // Require the same green picture on two polls so a late-registered job cannot slip past.
      const key = JSON.stringify([...runs, ...wfRuns].map((r) => r.name).sort());
      stable = key === lastKey ? stable + 1 : 1;
      lastKey = key;
      if (stable >= 2) return { state: 'green', failed: [] };
    } else {
      stable = 0;
      lastKey = null;
      if (c.state === 'none' && Date.now() - started > o.graceSec * 1000) return { state: 'nochecks', failed: [] };
    }
    if (Date.now() - started > o.timeoutMin * 60 * 1000) return { state: 'timeout', failed: [], reason: c.reason };
    await sleep(poll);
    poll = Math.min(Math.round(poll * 1.5), 120000);
  }
}

/** Build, push and wait on one train. Returns { state, name, mergedPrs, heads, baseSha, failed, reason }. */
async function runTrain(st, list) {
  const { o, git, summary, created, baseRef } = st;
  git('fetch', '--quiet', o.remote, o.base);
  const baseSha = git('rev-parse', baseRef);
  const stamp = new Date().toISOString().replace(/[-:]/g, '').replace(/\..*/, '');
  const name = `train/${stamp}-${++st.seq}`;
  git('switch', '-C', name, baseRef);
  created.add(name);
  const mergedPrs = [];
  const heads = {};
  for (const n of list) {
    const sha = addToTrain(st, n);
    if (sha === null) continue;
    mergedPrs.push(n);
    heads[n] = sha;
  }
  if (!mergedPrs.length) {
    deleteTrain(st, name);
    return { state: 'empty', name, mergedPrs, heads, baseSha, failed: [] };
  }
  const trainHead = git('rev-parse', 'HEAD');
  summary.trains.push({ branch: name, head: trainHead, base: baseSha, prs: mergedPrs });
  if (o.dryRun) {
    log(`dry run: train ${name} built locally with PRs ${mergedPrs.join(', ')}; not pushed`);
    deleteTrain(st, name);
    return { state: 'dry', name, mergedPrs, heads, baseSha, failed: [] };
  }
  git('push', o.remote, `refs/heads/${name}:refs/heads/${name}`);
  log(`pushed ${name} at ${trainHead.slice(0, 10)} with PRs ${mergedPrs.join(', ')}`);
  const res = await waitForChecks(st, trainHead);
  deleteTrain(st, name);
  return { ...res, name, mergedPrs, heads, baseSha };
}

/** Record why a train neither merged nor went red (infrastructure, timeout or no checks). */
function recordStop(st, res) {
  const why = { stopped: res.reason, timeout: `checks did not finish in time${res.reason ? ` (${res.reason})` : ''}`, nochecks: 'no check runs appeared' }[res.state];
  st.summary.stopped = { status: res.state === 'stopped' ? 'infrastructure' : res.state, train: res.name, reason: why, notMerged: res.mergedPrs };
}

/** Run a list: train, merge on green, bisect on red. Anything other than red stops the run. */
async function processList(st, list) {
  const { summary } = st;
  if (!list.length || summary.stopped) return;
  const res = await runTrain(st, list);
  if (res.state === 'empty') return;
  if (res.state === 'dry') {
    summary.wouldMerge.push(...res.mergedPrs);
    return;
  }
  if (res.state === 'green') {
    await st.mergeAll(res);
    return;
  }
  if (res.state !== 'red') {
    recordStop(st, res);
    return;
  }
  log(`train ${res.name} is red (${res.failed.join(', ')})`);
  if (res.mergedPrs.length === 1) {
    summary.culprits.push({ pr: res.mergedPrs[0], failedChecks: res.failed });
    return;
  }
  const [left, right] = halves(res.mergedPrs);
  await processList(st, left);
  await processList(st, right);
}

/** SIGINT/SIGTERM handler: clean up, record the interruption, print the summary and exit 1. */
function interruptHandler(st) {
  return (sig) => {
    log(`${sig}: cleaning up`);
    try { cleanup(st); } catch { /* best effort */ }
    retireMerged(st);
    st.summary.error = `interrupted by ${sig}`;
    finish(st);
    console.log(JSON.stringify(st.summary, null, 2));
    process.exit(1);
  };
}

/**
 * Run a merge train for the PRs in `o`.
 * @param {object} o parsed options (see parseArgs)
 * @param {{ sh?: Function, tryRun?: Function, sleep?: Function }} [deps] process and clock seams; tests inject stubs
 * @returns {Promise<object>} the summary; rejects only for preflight errors, later errors are recorded in it
 */
export async function run(o, deps = {}) {
  const st = createState(o, deps);
  preflight(st);
  const onSignal = interruptHandler(st);
  process.on('SIGINT', onSignal);
  process.on('SIGTERM', onSignal);
  // Preflight has passed: from here an error is recorded in the summary (exit 1), never thrown (exit 2).
  try {
    admitPrs(st);
    await processList(st, st.admitted);
  } catch (e) {
    st.summary.error = e.message;
  } finally {
    try { cleanup(st); } catch { /* best effort */ }
    process.off('SIGINT', onSignal);
    process.off('SIGTERM', onSignal);
    finish(st);
  }
  retireMerged(st);
  return st.summary;
}

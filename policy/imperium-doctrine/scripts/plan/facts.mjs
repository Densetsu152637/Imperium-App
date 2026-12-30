// What GitHub shows, kept per repository in a local cache (~/.imperium-tools/plan-cache, or IMPERIUM_PLAN_CACHE_DIR). The
// cache can be deleted at any time. Facts never decide on their own: they count only together with what the plan confirms.
//   facts = { repos: { <repoKey>: { name, fetchedAt, marker, pullsFrom, pullsGap, branches, pulls, bases, revertCommits, contained, released } } }
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { attempt, err, ok } from './result.mjs';
import { revertClaims } from './reverts.mjs';
import { commitChanges } from './store.mjs';

const FORMAT = 3;
/** How far back a base's history is read, in commits. */
export const MAX_HISTORY = 2000;
/** Pull requests read the first time, even when no merge asks for them, and the most that are ever read back. */
const FIRST_WINDOW = 300;
export const MAX_PULLS = 3000;

export const cacheDir = (env) => env.IMPERIUM_PLAN_CACHE_DIR || path.join(os.homedir(), '.imperium-tools', 'plan-cache');
const cacheFile = (dir, repo) => path.join(dir, `${repo.replace('/', '--')}.json`);
const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const SHAPE = ['branches', 'pulls', 'bases', 'contained', 'released'];

/** The cached facts of these repositories (repoKey). A missing, damaged or older file is simply not there. */
export function readFacts(dir, repos) {
  const read = repos.flatMap((repo) => {
    const text = attempt(() => JSON.parse(fs.readFileSync(cacheFile(dir, repo), 'utf8')));
    const f = text.ok ? text.value : null;
    const sound = isObj(f) && f.format === FORMAT && f.name?.toLowerCase() === repo && SHAPE.every((k) => isObj(f[k])) && Array.isArray(f.revertCommits);
    return sound ? [[repo, f]] : [];
  });
  return { repos: Object.fromEntries(read) };
}

/** Where the answers of an unfinished read of a repository are kept. */
export const journalFile = (dir, repo) => cacheFile(dir, repo).replace(/\.json$/, '.reading.jsonl');

export const writeRepoFacts = (dir, repo, repoFacts) => commitChanges([{ file: cacheFile(dir, repo), content: `${JSON.stringify(repoFacts)}\n` }]);

/** A day earlier, so that a commit made a little before GitHub recorded its merge is still in the range. */
const aDayBefore = (date) => (date === null ? null : new Date(Date.parse(date) - 86400000).toISOString().replace(/\.\d+Z$/, 'Z'));

/** What is known of a pull request after a light read of it: nothing is lost that its unchanged head still has. */
function refreshed(old, light) {
  if (!old || old.headSha !== light.headSha || old.state !== light.state) return light;
  return { ...old, ...light, commits: old.commits, files: old.files, checks: old.checks, closes: old.closes, more: old.more };
}

/**
 * Read the pull requests: all open ones, the recorded ones, and everything that changed since the last time. A revert of a
 * merge is always newer than the merge, so the first read goes back to the oldest merge that matters.
 * Returns { pulls, marker, pullsFrom, since, gap }: gap is true when there were more changes than MAX_PULLS.
 */
function readPulls(client, name, before, need) {
  const open = client.openPulls(name);
  if (!open.ok) return open;
  const pulls = new Map(Object.values(before?.pulls ?? {}).map((p) => [p.number, p]));
  for (const p of open.value) pulls.set(p.number, p);
  const seen = new Set(open.value.map((p) => p.number));
  /** Read these in full and drop the ones GitHub does not know. */
  const detail = (numbers, files) => {
    const read = client.pullsByNumber(name, numbers, { files });
    if (!read.ok) return read;
    for (const n of numbers) pulls.delete(n);
    for (const p of read.value) pulls.set(p.number, p);
    return ok(null);
  };
  const first = detail(need.recorded.filter((n) => !pulls.get(n)?.commits), false);
  if (!first.ok) return first;

  const since = aDayBefore(need.oldest(Object.fromEntries(pulls)));
  const isCovered = Boolean(before?.marker) && (since === null || (before.pullsFrom !== null && before.pullsFrom <= since));
  const stop = isCovered ? before.marker : [since, before?.marker].filter(Boolean).sort()[0] ?? null;
  const recent = client.recentPulls(name, stop, { min: before ? 0 : FIRST_WINDOW, max: MAX_PULLS });
  if (!recent.ok) return recent;
  for (const p of recent.value.pulls) {
    seen.add(p.number);
    pulls.set(p.number, refreshed(pulls.get(p.number), p));
  }
  const gap = !recent.value.complete;
  const isStale = (p) => p.state === 'OPEN' && (!seen.has(p.number) || !p.files || !p.commits);
  const stale = detail([...pulls.values()].filter(isStale).map((p) => p.number), true);
  if (!stale.ok) return stale;
  const recorded = new Set(need.recorded);
  const thin = [...pulls.values()].filter((p) => (!p.commits && (recorded.has(p.number) || p.reverts)) || (gap && recorded.has(p.number) && !seen.has(p.number)));
  const rest = detail(thin.map((p) => p.number), false);
  if (!rest.ok) return rest;
  for (const [n, p] of pulls) {
    let whole = ok(p);
    if (p.state === 'OPEN' && !need.isBase(p.head)) whole = client.completePull(name, p, 'files');
    if (whole.ok && recorded.has(n)) whole = client.completePull(name, whole.value, 'commits');
    if (!whole.ok) return whole;
    pulls.set(n, whole.value.state === 'OPEN' ? whole.value : { ...whole.value, files: null });
  }
  // Only the two lists move the marker: a pull request read by number says nothing about its neighbours.
  const marker = [before?.marker, ...open.value.map((p) => p.updatedAt), ...recent.value.pulls.map((p) => p.updatedAt)].filter(Boolean).sort().at(-1) ?? null;
  return ok({ pulls: Object.fromEntries(pulls), marker, pullsFrom: isCovered ? before.pullsFrom : stop, since, gap });
}

/**
 * Read the new commits of the listed bases: [[branch, { base, commits, forward }]]. `since` is the oldest merge that matters
 * (null when none does). Going on from the last seen commit uses an exact comparison, so commits with an older date that
 * arrive in a merge are seen too. `forward` is true when the last seen commit is still in the branch.
 */
function readBases(client, name, tips, before, since) {
  const steps = new Map();
  const unread = [];
  for (const [branch, tip] of tips) {
    const old = before?.bases[branch];
    if (since !== null && !(old?.from && old.from <= since)) { unread.push([branch, tip]); continue; }
    if (!old) { steps.set(branch, { base: { seen: tip, from: null, complete: true, reason: '' }, commits: [], forward: false }); continue; }
    if (old.seen === tip) { steps.set(branch, { base: old, commits: [], forward: true }); continue; }
    const step = client.advance(name, old.seen, tip, MAX_HISTORY);
    if (!step.ok) return step;
    const { forward, commits, complete } = step.value;
    const reason = !forward ? 'its last seen commit is gone (a forced push)' : complete ? old.reason : `it gained more than ${MAX_HISTORY} commits`;
    steps.set(branch, { base: { ...old, seen: tip, complete: old.complete && forward && complete, reason }, commits, forward: forward && complete });
  }
  const read = client.histories(name, unread.map(([, tip]) => tip), since, MAX_HISTORY);
  if (!read.ok) return read;
  for (const [i, [branch, tip]] of unread.entries()) {
    const { commits, complete } = read.value[i];
    const old = before?.bases[branch];
    const reason = complete ? old?.reason ?? '' : `more than ${MAX_HISTORY} commits since the oldest merge that matters`;
    steps.set(branch, { base: { seen: tip, from: since, complete: complete && (old?.complete ?? true), reason }, commits, forward: false });
  }
  return ok([...steps]);
}

const pairKey = (commit, tip) => `${commit}..${tip}`;

/** True, false, or undefined when nobody has asked GitHub yet. */
export const isContained = (repoFacts, commit, branch) => repoFacts.contained[pairKey(commit, repoFacts.bases[branch]?.seen)];

/**
 * Which wanted commits each base contains. The histories just read, and answers known before, settle nearly all. Only a
 * commit that no base seems to contain is asked about one by one; a base missed otherwise is merely not offered.
 */
function readContainment(client, name, before, steps, wanted) {
  const arrived = new Map(steps.map(([branch, { commits }]) => [branch, new Set(commits.map((c) => c.sha))]));
  const contained = {};
  for (const commit of wanted) {
    const answers = steps.map(([branch, { base, forward }]) => {
      const old = forward ? before?.contained[pairKey(commit, before.bases[branch]?.seen)] : undefined;
      return { branch, base, isIn: base.seen === commit || arrived.get(branch).has(commit) || old === true, isKnown: old !== undefined };
    });
    const isPlaced = answers.some((a) => a.isIn);
    for (const { base, isIn, isKnown } of answers) {
      let answer = ok(isIn);
      if (!isPlaced && !isKnown) answer = client.contains(name, commit, base.seen);
      if (!answer.ok) return answer;
      contained[pairKey(commit, base.seen)] = answer.value;
    }
  }
  return ok(contained);
}

/**
 * The first published release that contains each wanted merge: { sha: tag or null }. A found release stays. A run that
 * does not look drops every null, so "not released" is never older than the facts it stands in.
 */
function readReleases(client, name, before, pulls) {
  if (pulls.length === 0) return ok(Object.fromEntries(Object.entries(before?.released ?? {}).filter(([, tag]) => tag)));
  const list = client.releases(name);
  if (!list.ok) return list;
  const released = { ...before?.released };
  for (const p of pulls) {
    if (released[p.mergeCommit]) continue;
    released[p.mergeCommit] = null;
    for (const r of list.value.filter((x) => x.at >= p.mergedAt)) {
      const answer = client.contains(name, p.mergeCommit, r.sha);
      if (!answer.ok) return answer;
      if (answer.value) { released[p.mergeCommit] = r.tag; break; }
    }
  }
  return ok(released);
}

/**
 * Bring one repository up to date, all or nothing. need: { name, recorded: [number], isBase(branch), confirmable(pull):
 * its place in the bases matters, oldest(pulls): date or null, released: true when a consumer waits for releases }.
 */
export function refreshRepo(client, before, need, now) {
  const read = readPulls(client, need.name, before, need);
  if (!read.ok) return read;
  const { pulls, marker, pullsFrom, since, gap } = read.value;
  const branches = client.branches(need.name);
  if (!branches.ok) return branches;
  const listed = Object.entries(branches.value).filter(([branch]) => need.isBase(branch));
  const bases = readBases(client, need.name, listed, before, since);
  if (!bases.ok) return bases;
  const pullsGap = gap || before?.pullsGap === true;
  // After a gap a revert may be among the unread pull requests, so no base counts until root accepts it.
  const steps = bases.value.map(([branch, step]) => [branch, gap || (pullsGap && !before?.bases[branch])
    ? { ...step, base: { ...step.base, complete: false, reason: `more than ${MAX_PULLS} pull requests changed since the oldest merge that matters` } } : step]);
  const merged = Object.values(pulls).filter((p) => p.mergeCommit && need.confirmable(p));
  const contained = readContainment(client, need.name, before, steps, merged.map((p) => p.mergeCommit));
  if (!contained.ok) return contained;
  const released = readReleases(client, need.name, before, need.released ? merged : []);
  if (!released.ok) return released;
  const repo = need.name.toLowerCase();
  const reverts = new Map((before?.revertCommits ?? []).map((c) => [c.sha, c]));
  for (const { sha, message } of steps.flatMap(([, s]) => s.commits)) {
    const [title, ...body] = message.split('\n');
    const claims = revertClaims(repo, title, body.join('\n'));
    if (claims) reverts.set(sha, { sha, reverts: claims });
  }
  return ok({
    format: FORMAT, name: need.name, fetchedAt: now.toISOString(), marker, pullsFrom, pullsGap, branches: branches.value, pulls,
    bases: Object.fromEntries(steps.map(([b, s]) => [b, s.base])), revertCommits: [...reverts.values()],
    contained: contained.value, released: released.value,
  });
}

/** Root accepts the history of a base as it is now, after a gap. */
export function acceptHistory(repoFacts, branch) {
  const base = repoFacts.bases[branch];
  if (!base) return err(`no facts about branch ${branch} of ${repoFacts.name}; list it under bases in policy.json and run sync`);
  if (base.complete) return err(`the history of ${branch} in ${repoFacts.name} is complete; there is nothing to accept`);
  return ok({ ...repoFacts, bases: { ...repoFacts.bases, [branch]: { ...base, complete: true, reason: '' } } });
}

/**
 * The open pull requests of a repository with their changed files, release trains left out:
 * [{ ref, number, files, wholeRepo, node, nodes, security }]. `node` is null when no node is known. Needs annotated facts.
 */
export function openPullFiles(facts, repo) {
  const repoFacts = facts.repos[repo];
  if (!repoFacts) return [];
  return Object.values(repoFacts.pulls).filter((p) => p.state === 'OPEN' && !Object.hasOwn(repoFacts.bases, p.head)).map((p) => {
    const owner = facts.owners?.[`${repo}#${p.number}`] ?? { nodes: [], security: false };
    return { ref: `${repoFacts.name}#${p.number}`, number: p.number, files: p.files ?? [], wholeRepo: p.wholeRepo || p.files === null, node: owner.nodes[0] ?? null, nodes: owner.nodes, security: owner.security };
  });
}

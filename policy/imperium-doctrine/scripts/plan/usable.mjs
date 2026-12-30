// Whether finished work may be built on. Pure; every refusal has a fixed code. Two things must agree: what root confirmed
// in the plan (`delivery` in plan.json, or the status `done`) and what GitHub shows. A title, a branch name or a merge
// alone never makes work usable.
import { byPreference, isListed } from './policy.mjs';
import { nodeRepoKeys, parseRef, repoKey } from './repos.mjs';
import { buildSchedule } from './schedule.mjs';
import { revertsOf } from './reverts.mjs';
import { isContained } from './facts.mjs';
import { whyForeign } from './stages.mjs';

/** What root confirmed about a node: { prs, reverts, titleUncovered }, empty when nothing is. */
export const deliveryOf = (plan, id) => (Object.hasOwn(plan.delivery ?? {}, id) ? plan.delivery[id] : {});
export const isUnmet = (item) => !item.done && Boolean(item.unmet);

/** The recorded pull requests of a node with their facts: [{ ref, repo, number, key, pull }]; pull may be undefined. */
export const recordedPulls = (plan, node, facts) => node.prs.map((ref) => {
  const at = parseRef(plan, ref);
  return { ref, ...at, pull: facts.repos[at.repo]?.pulls[at.number] };
});

/** The recorded pull requests that carry work: one that GitHub shows as closed without a merge does not. */
export const livePulls = (plan, node, facts) => recordedPulls(plan, node, facts).filter((p) => p.pull?.state !== 'CLOSED');

/** Suspected reverts of a node's recorded pull requests that root has not cleared: [{ ref, by, sha }]. */
export function openReverts(plan, node, facts) {
  const cleared = new Set((deliveryOf(plan, node.id).reverts ?? []).map((r) => r.by.toLowerCase()));
  return recordedPulls(plan, node, facts).filter((p) => p.pull)
    .flatMap(({ ref, repo, pull }) => revertsOf(facts.repos[repo], pull, (name) => repoKey(plan, name) === repo).map((r) => ({ ref, ...r })))
    .filter((r) => !cleared.has(r.by.toLowerCase()) && !cleared.has(r.sha));
}

/** '' when the live recorded pull requests are exactly the confirmed ones and nothing else matches; otherwise what differs. */
export function setProblem(plan, node, facts) {
  const others = facts.unrecorded?.[node.id] ?? [];
  if (others.length) return `${others.join(', ')} matches it but is not recorded`;
  const confirmed = deliveryOf(plan, node.id).prs ?? [];
  if (confirmed.length === 0) return 'nobody has confirmed its pull requests (complete)';
  const keys = (refs) => [...new Set(refs.map((r) => parseRef(plan, r).key))].sort().join(' ');
  if (keys(confirmed) !== keys(livePulls(plan, node, facts).map((p) => p.ref))) return 'its recorded pull requests differ from the confirmed ones';
  const foreign = livePulls(plan, node, facts).find((p) => p.pull && whyForeign(plan, node, p.repo, p.pull));
  return foreign ? `${foreign.ref} cannot count: ${whyForeign(plan, node, foreign.repo, foreign.pull)}` : '';
}

const refusal = (code, detail) => ({ ok: false, code, detail });

/** The listed branches of one repository that contain all these pull requests, or why there are none. */
function basesHolding(facts, policy, repo, pulls) {
  const repoFacts = facts.repos[repo];
  const listed = Object.keys(repoFacts.bases).filter((b) => isListed(policy, repo, b)).sort(byPreference(policy, repo));
  const refs = pulls.map((p) => `${repoFacts.name}#${p.number}`).join(', ');
  const holding = listed.filter((b) => pulls.every((p) => isContained(repoFacts, p.mergeCommit, b) === true));
  const whole = holding.filter((b) => repoFacts.bases[b].complete);
  if (whole.length) return { ok: true, bases: whole.map((branch) => ({ repo: repoFacts.name, branch, sha: repoFacts.bases[branch].seen })) };
  if (holding.length) return refusal('history-incomplete', `${holding[0]} of ${repoFacts.name}: ${repoFacts.bases[holding[0]].reason}`);
  const astray = pulls.find((p) => !isListed(policy, repo, p.base));
  if (astray) return refusal('base-not-listed', `${repoFacts.name}#${astray.number} was merged into ${astray.base}, which policy.json does not list`);
  if (listed.some((b) => pulls.some((p) => isContained(repoFacts, p.mergeCommit, b) === undefined))) return refusal('facts-unavailable', `run sync: nothing is known yet about where ${refs} went`);
  return refusal('not-contained', `no listed branch of ${repoFacts.name} contains ${refs}`);
}

/** Where a node's merged work is: { ok, bases, external } or a refusal. `dependent` adds the rules of the node that builds on it. */
function placeOf(plan, node, facts, policy, dependent) {
  const pulls = livePulls(plan, node, facts);
  const unread = pulls.find((p) => !p.pull);
  if (unread) return refusal('facts-unavailable', `run sync: nothing is known about ${unread.ref}`);
  const unmerged = pulls.find((p) => p.pull.state !== 'MERGED');
  if (unmerged) return refusal('dep-open', `${unmerged.ref} is not merged`);
  const lost = pulls.find((p) => !p.pull.mergeCommit);
  if (lost) return refusal('facts-unavailable', `GitHub names no merge commit for ${lost.ref}`);
  const home = dependent ? nodeRepoKeys(plan, dependent) : { keys: [], unresolved: [] };
  const bases = [];
  const external = [];
  for (const repo of new Set(pulls.map((p) => p.repo))) {
    const here = pulls.filter((p) => p.repo === repo).map((p) => p.pull);
    // A dependent with a repository name nobody has declared might live here, so the stricter rule applies.
    const shared = home.keys.includes(repo) || home.unresolved.length > 0;
    const joint = basesHolding(facts, policy, repo, here);
    if (shared && !joint.ok) return joint;
    for (const p of here) {
      const alone = basesHolding(facts, policy, repo, [p]);
      if (!alone.ok) return alone;
    }
    if (joint.ok) bases.push(...joint.bases);
    if (home.keys.includes(repo)) continue;
    const consumers = home.unresolved.length ? [...policy.consumes.keys()] : home.keys;
    const waits = consumers.some((k) => policy.consumes.get(k)?.get(repo) === 'release');
    const unreleased = waits && here.find((p) => !facts.repos[repo].released[p.mergeCommit]);
    if (unreleased) return refusal('external-not-released', `no published release of ${facts.repos[repo].name} contains #${unreleased.number}`);
    external.push(...here.map((p) => ({ id: node.id, repo: facts.repos[repo].name, sha: p.mergeCommit })));
  }
  return { ok: true, bases, external };
}

/**
 * May other work build on this node? { ok, code, detail, provisional, bases, external, notices }.
 * `bases` lists, best first, the listed branches that contain all of its work in their repository; `external` lists the
 * exact commits in repositories that `dependent` does not change. `provisional`: merged, but not yet accepted.
 * Accepted (`done`) work is blocked only by a suspected revert; other doubts about it are `notices`.
 */
export function usable(plan, node, facts, policy, dependent = null) {
  const answer = (part) => ({ ok: true, code: '', detail: '', provisional: false, bases: [], external: [], notices: [], ...part });
  const isDone = node.status === 'done';
  if (!isDone && node.prs.length === 0 && !facts.unrecorded?.[node.id]) return answer(refusal('dep-open', 'it is not done and has no pull request'));
  const [revert] = openReverts(plan, node, facts);
  if (revert) return answer(refusal('revert-suspected', `${revert.by} says it reverts ${revert.ref}`));
  const problem = setProblem(plan, node, facts);
  if (isDone && problem) return answer({ notices: node.prs.length ? ['base not checked'] : [] });
  if (problem) return answer(refusal('pr-set', problem));
  const unmet = node.acceptance.findIndex(isUnmet);
  if (!isDone && unmet >= 0) return answer(refusal('dep-unmet', `check ${unmet + 1} is recorded as unmet`));
  if (!isDone && deliveryOf(plan, node.id).titleUncovered) return answer(refusal('dep-unmet', 'its title is recorded as not covered'));
  const place = placeOf(plan, node, facts, policy, dependent);
  if (place.ok) return answer({ provisional: !isDone, bases: place.bases, external: place.external });
  return answer(isDone ? { notices: [`${place.code}: ${place.detail}`] } : place);
}

/**
 * May a node start, as far as its dependencies go? { ok, code, detail, dep, provisional: [id], bases, external, notices }.
 * `bases` holds one branch for each repository of the node that its dependencies decide: one that contains all of them.
 */
export function startable({ plan, nodes }, node, facts, policy, schedule = buildSchedule(plan, nodes), together = new Set()) {
  const problem = schedule.blocked.get(node.id);
  if (problem) return { ...refusal(problem.code, problem.message), dep: problem.path[1] ?? null, provisional: false, bases: [], external: [], notices: [] };
  const outside = facts.external;
  const judged = outside?.nodes.size ? { ...plan, delivery: { ...plan.delivery, ...outside.delivery } } : plan;
  const verdict = (id) => {
    const found = nodes.get(id) ?? outside?.nodes.get(id);
    if (found) return usable(judged, found, facts, policy, node);
    return { ...refusal('external-unknown', outside?.why.get(id) ?? 'nothing is known about it'), provisional: false, bases: [], external: [], notices: [] };
  };
  // `together`: the members of the forest that is worked on as one; a dependency among them is met by build order.
  const verdicts = schedule.dependencies.get(node.id).filter((id) => !together.has(id)).map((id) => ({ id, ...verdict(id) }));
  const refused = verdicts.find((v) => !v.ok);
  const provisional = verdicts.filter((v) => v.provisional).map((v) => v.id);
  const notices = verdicts.flatMap((v) => v.notices.map((text) => ({ id: v.id, text })));
  const result = { ok: true, code: '', detail: '', dep: null, provisional, bases: [], external: verdicts.flatMap((v) => v.external), notices };
  if (refused) return { ...result, ok: false, code: refused.code, detail: refused.detail, dep: refused.id };
  for (const key of nodeRepoKeys(plan, node).keys) {
    const offers = verdicts.map((v) => ({ needed: v.provisional, list: v.bases.filter((b) => b.repo.toLowerCase() === key) })).filter(({ list }) => list.length);
    const needed = offers.filter((o) => o.needed);
    const inAll = (some) => some[0]?.list.find((b) => some.every(({ list }) => list.some((x) => x.branch === b.branch)));
    const base = inAll(offers) ?? inAll(needed) ?? offers[0]?.list[0];
    if (needed.length && !inAll(needed)) return { ...result, ok: false, code: 'not-contained', detail: `no one branch of ${base.repo} contains all of its dependencies`, bases: [] };
    if (!base) continue;
    // Accepted work never blocks, so a base without it is only pointed out.
    if (!inAll(offers)) notices.push({ id: node.id, text: `${base.branch} of ${base.repo} does not contain all of its accepted dependencies` });
    result.bases.push(base);
  }
  return result;
}

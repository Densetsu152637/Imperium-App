// Which pull requests belong to which node, and how far each node is. Pure: facts and plan go in, findings come out.
import { nodeRepoKeys, parseRef } from './repos.mjs';
import { idCompare, uniqSorted } from './result.mjs';
import { slug } from './store.mjs';
import { isTrusted } from './trust.mjs';

const RANK = { pending: 0, 'in progress': 1, 'in review': 2 };
const STATUS_OF = { building: 'in progress', built: 'in review', merged: 'in review' };

/** Why a pull request cannot stand for a node ('' when it can): wrong repository, a fork, or an outside author. */
export function whyForeign(plan, node, repo, pull) {
  const { keys } = nodeRepoKeys(plan, node);
  if (!keys.includes(repo)) return `its repository is not one of ${node.id}'s repositories (set repos, or declare the name with repo alias)`;
  return isTrusted(pull) ? '' : 'it comes from a fork or from someone who may not push to the repository';
}

/**
 * The one place that decides whether sync may record a pull request on a node by itself. Not while somebody holds the node:
 * agents open drafts early, and a recorded pull request would end the protection that the claim gives.
 */
export const mayRecord = (node, claims) => Object.hasOwn(RANK, node.status) && !claims.has(node.id);

/** Words of a title that could be node IDs: split at anything an ID cannot hold, without punctuation at the ends. */
const titleWords = (title) => title.split(/[^A-Za-z0-9._/#-]+/).map((w) => w.replace(/^[._/#-]+|[._/#-]+$/g, '')).filter(Boolean);

/** An unrecorded pull request against the nodes of its repository: null, or { kind: match|suggestion|conflict, ... }. */
function judge(pull, candidates, bySlug, holders) {
  const holder = holders.get(pull.head);
  if (holder && candidates.has(holder)) return { kind: 'match', nodes: [holder], why: '' };
  const named = uniqSorted(titleWords(pull.title).filter((w) => candidates.has(w)));
  const branch = pull.head.startsWith('node/') ? (bySlug.get(pull.head.slice(5)) ?? []) : [];
  const all = uniqSorted([...named, ...branch]);
  if (all.length === 0) {
    const hinted = [...candidates.values()].filter((n) => n.issues.some((i) => pull.closes.includes(i))).map((n) => n.id);
    return hinted.length ? { kind: 'suggestion', nodes: hinted, why: 'closes an issue of the node' } : null;
  }
  if (branch.length > 1) return { kind: 'conflict', nodes: all, why: `branch ${pull.head} stands for more than one node` };
  if (all.length > 1) return { kind: 'conflict', nodes: all, why: 'title and branch name more than one node' };
  if (named.length && branch.length) return { kind: 'match', nodes: all, why: '' };
  return { kind: 'suggestion', nodes: all, why: named.length ? 'only the title matches' : 'only the branch matches' };
}

/**
 * Match all known pull requests to nodes. Returns { byNode: Map<id, { recorded, matched, foreign, missing }>, findings }.
 * `recorded` and `matched` hold [{ ref, key, repo, pull }]; only `recorded` ones can ever help to unlock work.
 * claims: Map<id, claim>; the exact branch of an active claim matches its node too.
 */
export function matchPulls({ plan, nodes }, facts, claims = new Map()) {
  const holders = new Map([...claims.values()].map((c) => [c.branch, c.node]));
  const byNode = new Map([...nodes.keys()].map((id) => [id, { recorded: [], matched: [], foreign: [], missing: [] }]));
  const taken = new Set();
  for (const node of nodes.values()) {
    for (const ref of node.prs) {
      const { repo, number, key } = parseRef(plan, ref);
      taken.add(key);
      const pull = facts.repos[repo]?.pulls[number];
      if (!pull) { if (facts.repos[repo]) byNode.get(node.id).missing.push(ref); continue; }
      const why = whyForeign(plan, node, repo, pull);
      if (why) byNode.get(node.id).foreign.push({ ref, why, cause: nodeRepoKeys(plan, node).keys.includes(repo) ? 'author' : 'repository' });
      else byNode.get(node.id).recorded.push({ ref, key, repo, pull });
    }
  }
  const findings = [];
  const homes = new Map([...nodes.values()].map((n) => [n.id, nodeRepoKeys(plan, n).keys]));
  for (const [repo, { name, pulls }] of Object.entries(facts.repos)) {
    const candidates = new Map([...nodes].filter(([id]) => homes.get(id).includes(repo)));
    const bySlug = new Map();
    for (const id of candidates.keys()) bySlug.set(slug(id), [...(bySlug.get(slug(id)) ?? []), id]);
    for (const pull of Object.values(pulls)) {
      const key = `${repo}#${pull.number}`;
      if (pull.state === 'CLOSED' || taken.has(key) || !isTrusted(pull)) continue;
      const verdict = judge(pull, candidates, bySlug, holders);
      if (!verdict) continue;
      const ref = `${name}#${pull.number}`;
      if (verdict.kind === 'match') byNode.get(verdict.nodes[0]).matched.push({ ref, key, repo, pull });
      else if (verdict.nodes.some((id) => nodes.get(id).status !== 'done')) findings.push({ ...verdict, ref, title: pull.title });
    }
  }
  return { byNode, findings };
}

/** Facts with the owner of each known pull request, and the unrecorded matches of each node, written on them. */
export function annotate({ plan, nodes }, facts, claims) {
  const matches = matchPulls({ plan, nodes }, facts, claims);
  const owners = {};
  const unrecorded = {};
  for (const [id, m] of matches.byNode) {
    for (const { key } of [...m.recorded, ...m.matched]) {
      const known = owners[key] ?? { nodes: [], security: false };
      owners[key] = { nodes: [...known.nodes, id].sort(idCompare), security: known.security || nodes.get(id).security };
    }
    if (m.matched.length) unrecorded[id] = m.matched.map(({ ref }) => ref);
  }
  return { facts: { ...facts, owners, unrecorded }, matches };
}

/** How far a node is: open, building, built, merged or verified. `isMerged` is the verdict of usable.mjs about it. */
export function stageOf(plan, node, match, facts, isMerged) {
  if (node.status === 'done') return 'verified';
  const live = [...match.recorded, ...match.matched].map(({ pull }) => pull).filter((p) => p.state !== 'CLOSED');
  if (live.length === 0) {
    const branch = `node/${slug(node.id)}`;
    return nodeRepoKeys(plan, node).keys.some((repo) => Object.hasOwn(facts.repos[repo]?.branches ?? {}, branch)) ? 'building' : 'open';
  }
  if (isMerged) return 'merged';
  return live.some((p) => p.state === 'OPEN' && p.draft) ? 'building' : 'built';
}

/** The status a stage asks for, or null: never backwards, and never from blocked, owner-deferred or done. */
export function nextStatus(node, stage) {
  const wanted = STATUS_OF[stage];
  return wanted && Object.hasOwn(RANK, node.status) && RANK[wanted] > RANK[node.status] ? wanted : null;
}

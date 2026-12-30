// plan status: what is left, merged, released and waiting on the owner. Pure: the plan and the cached facts go in,
// nothing is written and GitHub is not asked. A feature is a group of nodes.
import { idCompare } from './result.mjs';
import { deliveryOf, isUnmet, livePulls, openReverts, setProblem } from './usable.mjs';

const STATES = ['left', 'waiting', 'postponed', 'done', 'merged', 'released'];
/** Kinds that only the owner can finish. */
const OWNERS_KINDS = ['decision', 'input'];

/** `release` of a node: 'none' (nothing to release), 'unknown', 'no' or a list of { repo, tag }. */
function releaseOf(facts, pulls) {
  const found = pulls.map(({ repo, pull }) => {
    const tag = facts.repos[repo]?.released[pull?.mergeCommit];
    return tag ? { repo: facts.repos[repo].name, tag } : tag;
  });
  if (found.length === 0 || found.includes(undefined)) return 'unknown';
  return found.includes(null) ? 'no' : found;
}

function stateOf(plan, node, facts) {
  const isDone = node.status === 'done';
  if (!isDone) {
    if (node.status === 'owner-deferred') return { state: node.requested ? 'postponed' : 'waiting', release: 'no' };
    if (OWNERS_KINDS.includes(node.kind)) return { state: 'waiting', release: 'no' };
  }
  if (openReverts(plan, node, facts).length) return { state: 'left', release: 'no' };
  const pulls = livePulls(plan, node, facts);
  const isMerged = pulls.length > 0 && pulls.every((p) => p.pull?.state === 'MERGED');
  const isConfirmed = setProblem(plan, node, facts) === '';
  if (!isDone) {
    const isMet = !node.acceptance.some(isUnmet) && !deliveryOf(plan, node.id).titleUncovered;
    if (!(isMerged && isConfirmed && isMet)) return { state: 'left', release: 'no' };
  }
  if (!isMerged) return { state: 'done', release: node.kind === 'pr' || pulls.length ? 'unknown' : 'none' };
  const release = isConfirmed ? releaseOf(facts, pulls) : 'unknown';
  return { state: Array.isArray(release) ? 'released' : 'merged', release };
}

/** The releases as text; the repository is named only when there is more than one. */
function versions(list) {
  const isMixed = new Set(list.map((r) => r.repo)).size > 1;
  return [...new Set(list.map((r) => (isMixed ? `${r.repo} ${r.tag}` : r.tag)))].sort(idCompare).join(', ');
}

const shown = (release) => {
  if (Array.isArray(release)) return versions(release);
  return { none: '-', no: 'not released', unknown: 'unknown' }[release];
};

/** A feature is released only when nothing of it is open and every part that has code is in a release. */
function versionOf(parts) {
  if (parts.some((p) => p.release === 'no')) return 'not released';
  if (parts.some((p) => p.release === 'unknown')) return 'unknown';
  const all = parts.flatMap((p) => (Array.isArray(p.release) ? p.release : []));
  return all.length ? versions(all) : '-';
}

/** { features, nodes, waiting, postponed } of a plan state and annotated facts. */
export function planStatus({ plan, nodes }, facts) {
  const all = [...nodes.values()].sort((a, b) => idCompare(a.id, b.id)).map((node) => ({ node, ...stateOf(plan, node, facts) }));
  const names = [...new Set(all.map((p) => p.node.group))].sort(idCompare);
  return {
    features: names.map((feature) => {
      const parts = all.filter((p) => p.node.group === feature);
      const counts = Object.fromEntries(STATES.map((s) => [s, parts.filter((p) => p.state === s).length]));
      return { feature, ...counts, version: versionOf(parts) };
    }),
    nodes: all.map(({ node, state, release }) => ({ id: node.id, feature: node.group, title: node.title, state, release: shown(release) })),
    waiting: all.filter((p) => p.state === 'waiting').map(({ node }) => ({ id: node.id, title: node.title })),
    postponed: all.filter((p) => p.state === 'postponed').map(({ node }) => ({ id: node.id, title: node.title, requested: node.requested, reason: node.blockedReason || 'no reason recorded' })),
  };
}

/** The sections of the text form, each as rows for the table printer `pad`. */
export function formatStatus({ features, waiting, postponed }, pad) {
  const indented = (rows) => pad(rows).replace(/^/gm, '  ');
  return [
    features.length ? pad([['feature', ...STATES, 'version'], ...features.map((f) => [f.feature, ...STATES.map((s) => f[s]), f.version])]) : 'the plan has no nodes',
    ...(waiting.length ? [`waiting on you:\n${indented(waiting.map((n) => [n.id, n.title]))}`] : []),
    ...(postponed.length ? [`postponed owner requests:\n${indented(postponed.map((n) => [n.id, n.requested, n.reason, n.title]))}`] : []),
  ].join('\n\n');
}

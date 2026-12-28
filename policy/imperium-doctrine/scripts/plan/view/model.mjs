// The data behind the page that `view` writes: what the plan says plus what graph.mjs works out from it. Pure and
// deterministic; the page's own code only filters, walks and draws what is here.
import { checkPlan } from '../check.mjs';
import { byHolds, gatesHolding, holdCounts, openWaits, readyNodes } from '../graph.mjs';
import { nodeRepos, unknownReposNote } from '../repos.mjs';
import { idCompare, uniqSorted } from '../result.mjs';

const STATE_OF = { done: 'done', 'in progress': 'active', 'in review': 'active', blocked: 'blocked', 'owner-deferred': 'deferred' };

/** Why a pending item cannot start, beyond the open items it waits for; an empty string when those say it all. */
function waitingReason(plan, node, waits, missing) {
  if (missing.length) return `It depends on ${missing.join(', ')}, which this plan does not have.`;
  if (node.kind === 'unrefined') return 'It must be refined before it can start.';
  if (waits.length || gatesHolding(plan, node).length) return '';
  if (node.kind === 'input') return 'It is an outside input, not work to start here.';
  return 'The roadmap marks it as optional, deferred or a candidate, and nothing that is required needs it yet.';
}

/** Short names for repositories: the part after the owner when that is unique, else the full name. */
function repoLabels(names) {
  const short = (n) => n.slice(n.lastIndexOf('/') + 1) || n;
  return names.map((id) => ({ id, label: names.filter((n) => short(n) === short(id)).length === 1 ? short(id) : id }));
}

function toItem(plan, node, { ready, waits, holds }) {
  const state = STATE_OF[node.status] ?? (ready.has(node.id) ? 'ready' : 'waiting');
  const own = waits.get(node.id) ?? [];
  const missing = node.depends.filter((id) => !holds.has(id)).sort(idCompare);
  return {
    id: node.id, title: node.title, state, status: node.status, group: node.group, kind: node.kind, size: node.size,
    repos: nodeRepos(plan, node), holds: holds.get(node.id), waits: own, gates: gatesHolding(plan, node).map((g) => g.id),
    depends: [...node.depends].sort(idCompare), reason: state === 'waiting' ? waitingReason(plan, node, own, missing) : '',
    blocked: node.blockedReason, security: node.security ? node.securityReason : '', owner: node.owner ?? '',
    checks: node.acceptance.map(({ text, done }) => ({ text, done })), prs: node.prs, issues: node.issues, paths: node.paths,
    aliases: node.aliases, notes: node.notes, source: node.source ? `${node.source.ref}#L${node.source.rowLine}` : '',
  };
}

/**
 * The page's data for a loaded plan. Items come in the page's one order: most open items held up first, then ID.
 * made: { madeAt, madeFrom } as given on the command line; without them the page does not say when it was made.
 */
export function buildModel({ plan, nodes }, { madeAt = '', madeFrom = '' } = {}) {
  const all = [...nodes.values()];
  const facts = { ready: new Set(readyNodes(plan, nodes).map((n) => n.id)), waits: openWaits(plan, nodes), holds: holdCounts(plan, nodes) };
  const items = all.toSorted(byHolds(facts.holds)).map((n) => toItem(plan, n, facts));
  const groups = new Map(plan.groups.map((g) => [g.id, g.title]));
  const errors = checkPlan({ plan, nodes: all, problems: [] }).filter((f) => f.level === 'error');
  return {
    title: plan.title, madeAt, madeFrom, items,
    repos: repoLabels(uniqSorted(items.flatMap((i) => i.repos))),
    groups: uniqSorted(all.map((n) => n.group)).map((id) => ({ id, title: groups.get(id) || id })),
    gates: plan.gates.filter((g) => g.open).map((g) => ({ id: g.id, title: g.title })),
    notices: [
      errors.length ? `The plan has ${errors.length} error(s), so numbers may be wrong; run check. First: ${errors[0].message}` : null,
      unknownReposNote(plan, all),
    ].filter(Boolean),
  };
}

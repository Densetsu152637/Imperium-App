// The data behind the page that `view` writes: what the plan says plus what graph.mjs works out from it. Pure and
// deterministic; the page's own code only filters, walks and draws what is here.
import { checkPlan } from '../check.mjs';
import { describeRef, linkedFindings } from '../external.mjs';
import { byHolds, gatesHolding, holdCounts, openWaits, readyNodes } from '../graph.mjs';
import { nodeRepos, unknownReposNote } from '../repos.mjs';
import { idCompare, uniqSorted } from '../result.mjs';
import { buildSchedule } from '../schedule.mjs';
import { clean } from '../text.mjs';

const ERROR_PREVIEW_COUNT = 3;
const ERROR_PREVIEW_LENGTH = 160;
const STATE_OF = { done: 'done', 'in progress': 'active', 'in review': 'active', blocked: 'blocked', 'owner-deferred': 'deferred' };

/** Why a pending item cannot start, beyond the open items it waits for; an empty string when those say it all. */
function waitingReason(plan, node, waits, missing, others) {
  if (missing.length) return `It depends on ${missing.join(', ')}, which this plan does not have.`;
  if (node.kind === 'unrefined') return 'It must be refined before it can start.';
  if (waits.length || others.length || gatesHolding(plan, node).length) return '';
  if (node.kind === 'input') return 'It is an outside input, not work to start here.';
  return 'The roadmap marks it as optional, deferred or a candidate, and nothing that is required needs it yet.';
}

/** Short names for repositories: the part after the owner when that is unique, else the full name. */
function repoLabels(names) {
  const short = (n) => n.slice(n.lastIndexOf('/') + 1) || n;
  return names.map((id) => ({ id, label: names.filter((n) => short(n) === short(id)).length === 1 ? short(id) : id }));
}

function toItem(plan, node, { ready, waits, holds, info, schedule }) {
  const state = STATE_OF[node.status] ?? (ready.has(node.id) ? 'ready' : 'waiting');
  const own = waits.get(node.id) ?? [];
  const dependencies = schedule.dependencies.get(node.id);
  const finding = schedule.blocked.get(node.id);
  const problem = finding?.code === 'unknown-dependency' ? null : finding;
  const missing = dependencies.filter((id) => !holds.has(id) && !info.has(id)).sort(idCompare);
  const others = dependencies.filter((id) => info.has(id)).sort(idCompare).map((id) => describeRef(info.get(id)));
  const otherText = others.length ? `Other plans: ${others.join('; ')}.` : '';
  const outside = Object.fromEntries(dependencies.filter((id) => info.has(id)).map((id) => [id, { text: describeRef(info.get(id)), done: info.get(id).status === 'done' }]));
  return {
    ...(others.length ? { outside } : {}),
    id: node.id, title: node.title, state, status: node.status, group: node.group, kind: node.kind, size: node.size,
    repos: nodeRepos(plan, node), holds: holds.get(node.id), waits: own, gates: gatesHolding(plan, node).map((g) => g.id),
    depends: dependencies, reason: [state === 'waiting' ? problem?.message ?? waitingReason(plan, node, own, missing, others) : '', otherText].filter(Boolean).join(' '),
    blocked: node.blockedReason, security: node.security ? node.securityReason : '', owner: node.owner ?? '',
    checks: node.acceptance.map(({ text, done }) => ({ text, done })), prs: node.prs, issues: node.issues, paths: node.paths,
    aliases: node.aliases, notes: node.notes, source: node.source ? `${node.source.ref}#L${node.source.rowLine}` : '',
  };
}

function errorNotices(errors, preferred) {
  if (!errors.length) return [];
  const ordered = [preferred, ...errors.filter(({ check }) => check !== undefined), ...errors].filter(Boolean);
  const byKind = new Map();
  for (const error of ordered) {
    const kind = error.code.endsWith('cycle') ? 'cycle' : error.failure ?? error.code;
    if (!byKind.has(kind)) byKind.set(kind, error);
  }
  const previews = [...new Set([...byKind.values(), ...ordered])].slice(0, ERROR_PREVIEW_COUNT)
    .map(({ message }) => clean(message, ERROR_PREVIEW_LENGTH));
  const count = previews.length < errors.length ? ` Showing ${previews.length} of ${errors.length}.` : '';
  const summary = `The plan has ${errors.length} error(s), so numbers may be wrong.${count} Run check for full diagnostics.`;
  return [`${summary} ${previews[0]}`, ...previews.slice(1)];
}

/**
 * The page's data for a loaded plan. Items come in the page's one order: most open items held up first, then ID.
 * made: { madeAt, madeFrom } as given on the command line; without them the page does not say when it was made.
 */
export function buildModel({ plan, nodes }, { madeAt = '', madeFrom = '' } = {}, outside = null) {
  const all = [...nodes.values()];
  const schedule = buildSchedule(plan, nodes, outside?.scheduleLinks);
  const waits = openWaits(plan, nodes, schedule);
  const facts = { info: outside?.info ?? new Map(), ready: new Set(readyNodes(plan, nodes, undefined, outside?.nodes, schedule).map((n) => n.id)), waits, holds: holdCounts(plan, nodes, waits), schedule };
  const items = all.toSorted(byHolds(facts.holds)).map((n) => toItem(plan, n, facts));
  const groups = new Map(plan.groups.map((g) => [g.id, g.title]));
  const linked = linkedFindings(all, outside, schedule);
  const errors = [...checkPlan({ plan, nodes: all, problems: [] }), ...linked].filter(({ level }) => level === 'error');
  const preferred = linked.find(({ code, check }) => code === 'external-cycle' && check !== undefined);
  return {
    title: plan.title, madeAt, madeFrom, items,
    repos: repoLabels(uniqSorted(items.flatMap((i) => i.repos))),
    groups: uniqSorted(all.map((n) => n.group)).map((id) => ({ id, title: groups.get(id) || id })),
    gates: plan.gates.filter((g) => g.open).map((g) => ({ id: g.id, title: g.title })),
    notices: [
      ...errorNotices(errors, preferred),
      unknownReposNote(plan, all),
      ...(outside?.notes ?? []),
    ].filter(Boolean),
  };
}

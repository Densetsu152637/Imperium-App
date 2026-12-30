// Graph reads over a plan: cycles, gates, the ready set and oversplit proposals. All pure; none changes a node.
import { reach } from './reach.mjs';
import { idCompare } from './result.mjs';
import { buildSchedule, gateCovers, gateKey } from './schedule.mjs';

/** The open gates that name the node or its group. */
export const gatesHolding = (plan, node) => plan.gates.filter((g) => g.open && gateCovers(g, node));

/** True when an open gate names the node or its group. */
export const isGated = (plan, node) => gatesHolding(plan, node).length > 0;

/**
 * What each open node waits for now: Map<id, [{ id, gate }]>. An entry is an open dependency (gate null) or an open input
 * of an open gate that holds the node, also through prerequisite gates (gate is the ID of the gate that names the node).
 */
export function openWaits(plan, nodes, { dependencies } = buildSchedule(plan, nodes)) {
  const isOpen = (id) => nodes.has(id) && nodes.get(id).status !== 'done';
  const openGates = new Map(plan.gates.filter((g) => g.open).map((g) => [g.id, g]));
  const gateInputs = new Map([...openGates.keys()].map((id) => {
    const chain = [id, ...reach(id, (g) => (openGates.get(g).dependsOnGates ?? []).filter((x) => openGates.has(x)))];
    return [id, chain.flatMap((g) => dependencies.get(gateKey(g)) ?? []).filter(isOpen)];
  }));
  return new Map([...nodes.values()].filter((n) => isOpen(n.id)).map((n) => {
    const waits = new Map(dependencies.get(n.id).filter(isOpen).map((id) => [id, null]));
    for (const gate of gatesHolding(plan, n)) {
      for (const id of [...gateInputs.get(gate.id)].sort(idCompare)) if (id !== n.id && !waits.has(id)) waits.set(id, gate.id);
    }
    return [n.id, [...waits].map(([id, gate]) => ({ id, gate }))];
  }));
}

/** How many open nodes wait for each node, directly or through other open nodes: Map<id, count>. A done node holds none. */
export function holdCounts(plan, nodes, waitsByNode = openWaits(plan, nodes)) {
  const heldBy = new Map([...nodes.keys()].map((id) => [id, []]));
  for (const [id, waits] of waitsByNode) for (const w of waits) heldBy.get(w.id).push(id);
  return new Map([...nodes.keys()].map((id) => [id, reach(id, (x) => heldBy.get(x)).length]));
}

/** Comparator: the nodes that hold up the most open nodes first, then ID order. */
export const byHolds = (holds) => (a, b) => holds.get(b.id) - holds.get(a.id) || idCompare(a.id, b.id);

/** Whether a dependency counts: a node of this plan, or a stand-in for a node of another plan. */
const isFinished = (nodes, outside, dep, node, isMet) => {
  const found = nodes.get(dep) ?? outside.get(dep);
  return Boolean(found) && isMet(found, node);
};

const holdsForDemand = (node) => {
  const qualifier = /\((.+)\)$/.exec(node.source?.status ?? '')?.[1];
  return qualifier?.split(',').some((part) => /^(?:optional|deferred|candidate|only[- ]when[- ]measured)$/i.test(part.trim())) ?? false;
};

function roadmapReady(pending, nodes, isMet, outside, dependencies) {
  const eligible = new Map(pending.filter((node) => node.kind !== 'input').map((node) => [node.id, node]));
  const qualified = new Set([...eligible.values()].filter(holdsForDemand).map(({ id }) => id));
  const required = new Set([...eligible.keys()].filter((id) => !qualified.has(id)));
  const ready = [];
  // A Set iterator visits newly required inputs once, including when chains converge.
  for (const id of required) {
    const node = eligible.get(id);
    const unfinished = dependencies.get(node.id).filter((dep) => !isFinished(nodes, outside, dep, node, isMet));
    if (unfinished.length === 0) ready.push(node);
    else if (unfinished.length === 1 && qualified.has(unfinished[0])) required.add(unfinished[0]);
  }
  return ready;
}

/**
 * Pending nodes with finished inputs and no open gates, in ID order, applying roadmap scheduling rules.
 * `isMet(dependency, node)` says whether a dependency counts as finished; by default only `done` does.
 */
export function readyNodes(plan, nodes, isMet = (dep) => dep.status === 'done', outside = new Map(), schedule = buildSchedule(plan, nodes)) {
  const { blocked, dependencies } = schedule;
  const pending = [...nodes.values()].filter((n) => n.status === 'pending' && n.kind !== 'unrefined' && !isGated(plan, n) && !blocked.has(n.id));
  const ready = plan.source
    ? roadmapReady(pending, nodes, isMet, outside, dependencies)
    : pending.filter((n) => dependencies.get(n.id).every((d) => isFinished(nodes, outside, d, n, isMet)));
  return ready.sort((a, b) => idCompare(a.id, b.id));
}

const norm = (p) => p.replace(/[\\]/g, '/').replace(/\/+$/, '');
/** Two path lists overlap when a path in one equals, or is inside, a path in the other. */
export function pathsOverlap(a, b) {
  for (const x of a.map(norm).filter(Boolean)) {
    for (const y of b.map(norm).filter(Boolean)) {
      if (x === y || x.startsWith(`${y}/`) || y.startsWith(`${x}/`)) return true;
    }
  }
  return false;
}

export const OVERSPLIT_MAX_ITEMS = 2;

/**
 * Chains of tiny pending nodes: same group, joined by a direct dependency, overlapping paths, each with at most two
 * acceptance items, never security nodes. Returns components of two or more node IDs (each sorted), in ID order.
 * `canMerge(ids)` lets the caller drop a chain whose merge would be refused (a cycle through an outside node).
 */
export function oversplitChains(nodes, canMerge = () => true) {
  const cand = [...nodes.values()].filter((n) => n.status === 'pending' && !n.security && n.kind === 'pr' && n.acceptance.length <= OVERSPLIT_MAX_ITEMS);
  const byId = new Map(cand.map((n) => [n.id, n]));
  const parent = new Map(cand.map((n) => [n.id, n.id]));
  const find = (x) => (parent.get(x) === x ? x : (parent.set(x, find(parent.get(x))), parent.get(x)));
  for (const n of cand) {
    for (const d of n.depends) {
      const o = byId.get(d);
      if (o && o.group === n.group && pathsOverlap(n.paths, o.paths)) parent.set(find(n.id), find(o.id));
    }
  }
  const groups = new Map();
  for (const n of cand) {
    const r = find(n.id);
    if (!groups.has(r)) groups.set(r, []);
    groups.get(r).push(n.id);
  }
  return [...groups.values()]
    .filter((ids) => ids.length >= 2)
    .map((ids) => ids.sort(idCompare))
    .filter((ids) => canMerge(ids))
    .sort((a, b) => idCompare(a[0], b[0]));
}

/** The root of a chain: the member that depends on no other member (the first in ID order if several). */
export function chainRoot(nodes, ids) {
  const set = new Set(ids);
  return ids.find((id) => !nodes.get(id).depends.some((d) => set.has(d))) ?? ids[0];
}

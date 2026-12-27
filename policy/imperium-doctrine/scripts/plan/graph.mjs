// Graph reads over a plan: cycles, gates, the ready set and oversplit proposals. All pure; none changes a node.
import { reach } from './reach.mjs';
import { idCompare } from './result.mjs';

/** The first dependency cycle as a list of IDs that starts and ends on the same node, or null. */
export function findCycle(nodes) {
  const color = new Map();
  const stack = [];
  const visit = (id) => {
    color.set(id, 1);
    stack.push(id);
    for (const d of [...nodes.get(id).depends].sort(idCompare)) {
      if (!nodes.has(d)) continue;
      if (color.get(d) === 1) return [...stack.slice(stack.indexOf(d)), d];
      if (!color.has(d)) {
        const c = visit(d);
        if (c) return c;
      }
    }
    stack.pop();
    color.set(id, 2);
    return null;
  };
  for (const id of [...nodes.keys()].sort(idCompare)) {
    if (color.has(id)) continue;
    const c = visit(id);
    if (c) return c;
  }
  return null;
}

/** The open gates that name the node or its group. */
export const gatesHolding = (plan, node) => plan.gates.filter((g) => g.open && (g.nodes.includes(node.id) || g.groups.includes(node.group)));

/** True when an open gate names the node or its group. */
export const isGated = (plan, node) => gatesHolding(plan, node).length > 0;

/**
 * What each open node waits for now: Map<id, [{ id, gate }]>. An entry is an open dependency (gate null) or an open input
 * of an open gate that holds the node, also through prerequisite gates (gate is the ID of the gate that names the node).
 */
export function openWaits(plan, nodes) {
  const isOpen = (id) => nodes.has(id) && nodes.get(id).status !== 'done';
  const openGates = new Map(plan.gates.filter((g) => g.open).map((g) => [g.id, g]));
  const gateInputs = new Map([...openGates.keys()].map((id) => {
    const chain = [id, ...reach(id, (g) => (openGates.get(g).dependsOnGates ?? []).filter((x) => openGates.has(x)))];
    return [id, chain.flatMap((g) => openGates.get(g).dependsOnNodes ?? []).filter(isOpen)];
  }));
  return new Map([...nodes.values()].filter((n) => isOpen(n.id)).map((n) => {
    const waits = new Map(n.depends.filter(isOpen).sort(idCompare).map((id) => [id, null]));
    for (const gate of gatesHolding(plan, n)) {
      for (const id of [...gateInputs.get(gate.id)].sort(idCompare)) if (id !== n.id && !waits.has(id)) waits.set(id, gate.id);
    }
    return [n.id, [...waits].map(([id, gate]) => ({ id, gate }))];
  }));
}

/** How many open nodes wait for each node, directly or through other open nodes: Map<id, count>. A done node holds none. */
export function holdCounts(plan, nodes) {
  const heldBy = new Map([...nodes.keys()].map((id) => [id, []]));
  for (const [id, waits] of openWaits(plan, nodes)) for (const w of waits) heldBy.get(w.id).push(id);
  return new Map([...nodes.keys()].map((id) => [id, reach(id, (x) => heldBy.get(x)).length]));
}

/** Comparator: the nodes that hold up the most open nodes first, then ID order. */
export const byHolds = (holds) => (a, b) => holds.get(b.id) - holds.get(a.id) || idCompare(a.id, b.id);

/** Check the combined node and gate schedule, independently of the hard-edge graph. */
export function findGateCycle(nodes, gates) {
  const gateKey = (id) => `gate ${id}`;
  const schedule = new Map([...nodes].map(([id, node]) => [id, {
    depends: [...node.depends, ...gates.filter((gate) => gate.nodes.includes(id) || gate.groups.includes(node.group)).map((gate) => gateKey(gate.id))],
  }]));
  for (const gate of gates) schedule.set(gateKey(gate.id), {
    depends: [...(gate.dependsOnNodes ?? []), ...(gate.dependsOnGates ?? []).map(gateKey)],
  });
  const cycle = findCycle(schedule);
  return cycle?.some((id) => id.startsWith('gate ')) ? cycle : null;
}

const holdsForDemand = (node) => {
  const qualifier = /\((.+)\)$/.exec(node.source?.status ?? '')?.[1];
  return qualifier?.split(',').some((part) => /^(?:optional|deferred|candidate|only[- ]when[- ]measured)$/i.test(part.trim())) ?? false;
};

function roadmapReady(pending, nodes, isMet) {
  const eligible = new Map(pending.filter((node) => node.kind !== 'input').map((node) => [node.id, node]));
  const qualified = new Set([...eligible.values()].filter(holdsForDemand).map(({ id }) => id));
  const required = new Set([...eligible.keys()].filter((id) => !qualified.has(id)));
  const ready = [];
  // A Set iterator visits newly required inputs once, including when chains converge.
  for (const id of required) {
    const node = eligible.get(id);
    const unfinished = node.depends.filter((dep) => !(nodes.has(dep) && isMet(nodes.get(dep), node)));
    if (unfinished.length === 0) ready.push(node);
    else if (unfinished.length === 1 && qualified.has(unfinished[0])) required.add(unfinished[0]);
  }
  return ready;
}

/**
 * Pending nodes with finished inputs and no open gates, in ID order, applying roadmap scheduling rules.
 * `isMet(dependency, node)` says whether a dependency counts as finished; by default only `done` does.
 */
export function readyNodes(plan, nodes, isMet = (dep) => dep.status === 'done') {
  const pending = [...nodes.values()].filter((n) => n.status === 'pending' && n.kind !== 'unrefined' && !isGated(plan, n));
  const ready = plan.source
    ? roadmapReady(pending, nodes, isMet)
    : pending.filter((n) => n.depends.every((d) => nodes.has(d) && isMet(nodes.get(d), n)));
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

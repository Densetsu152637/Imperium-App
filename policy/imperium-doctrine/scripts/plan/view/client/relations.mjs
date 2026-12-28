// What waits for what among the items. Pure. The waits and hold counts come from the plan tool; this walks them.
import { reach } from '../../reach.mjs';
import { inRepo, itemFilter } from './filters.mjs';

/** True when both items name repositories and share none, so a link between them crosses repositories. */
export const crosses = (a, b) => a.repos.length > 0 && b.repos.length > 0 && !a.repos.some((r) => b.repos.includes(r));

/** Lookups over the items: byId, waits(id) and holders(id) as links { id, gate }, and the open items reached either way. */
export function buildIndex(items) {
  const byId = new Map(items.map((i) => [i.id, i]));
  const heldBy = new Map(items.map((i) => [i.id, []]));
  for (const i of items) for (const w of i.waits) heldBy.get(w.id).push({ id: i.id, gate: w.gate });
  const waits = (id) => byId.get(id).waits;
  const holders = (id) => heldBy.get(id);
  return {
    byId, waits, holders,
    allWaits: (id) => reach(id, (x) => waits(x).map((l) => l.id)),
    allHolders: (id) => reach(id, (x) => holders(x).map((l) => l.id)),
  };
}

/**
 * The open items that must finish before an item, in steps: every item of a step waits only for items of earlier steps.
 * The number of steps is the length of the longest chain.
 */
export function chainSteps(index, id) {
  const step = new Map();
  const stepOf = (x) => {
    if (step.has(x)) return step.get(x);
    step.set(x, 0); // ends the walk on a plan that has a cycle
    step.set(x, 1 + Math.max(0, ...index.waits(x).map((l) => stepOf(l.id))));
    return step.get(x);
  };
  const steps = [];
  for (const x of index.allWaits(id)) (steps[stepOf(x) - 1] ??= []).push(x);
  return steps.filter(Boolean);
}

/** The item and its open neighbours up to depth links away in either direction. */
export function neighbourhood(index, id, depth) {
  const walk = (links) => {
    const seen = new Set([id]);
    let edge = [id];
    for (let i = 0; i < depth && edge.length; i++) {
      edge = [...new Set(edge.flatMap((x) => links(x).map((l) => l.id)))].filter((x) => !seen.has(x));
      edge.forEach((x) => seen.add(x));
    }
    return seen;
  };
  return [...new Set([...walk(index.waits), ...walk(index.holders)])];
}

/** The links whose both ends are among ids: { from (finishes first), to (waits), gate, cross }. */
export function linksAmong(index, ids) {
  const inside = new Set(ids);
  return ids.flatMap((to) => index.waits(to).filter((l) => inside.has(l.id)).map((l) => ({
    from: l.id, to, gate: l.gate, cross: crosses(index.byId.get(l.id), index.byId.get(to)),
  })));
}

/**
 * The open items outside a repository that its open items wait for directly: { item, direct, total }. direct lists the
 * repository's items that wait for it, total counts those that wait directly or through others. Most held up first.
 * An item that names no repository is not counted as being in another one.
 */
export function waitsElsewhere(index, repo) {
  const direct = new Map();
  for (const mine of index.byId.values()) {
    if (!mine.repos.includes(repo)) continue;
    for (const l of mine.waits) if (index.byId.get(l.id).repos.length && !inRepo(index.byId.get(l.id), repo)) direct.set(l.id, [...(direct.get(l.id) ?? []), mine.id]);
  }
  return [...direct].map(([id, ids]) => ({
    item: index.byId.get(id), direct: ids, total: index.allHolders(id).filter((x) => inRepo(index.byId.get(x), repo)).length,
  })).sort((a, b) => b.total - a.total || b.item.holds - a.item.holds || (a.item.id < b.item.id ? -1 : 1));
}

/** The open items without a repository that a repository's open items wait for directly. */
export function waitsUnplaced(index, repo) {
  const mine = [...index.byId.values()].filter((i) => i.repos.includes(repo));
  return [...new Set(mine.flatMap((i) => i.waits.map((l) => l.id)))].filter((id) => !index.byId.get(id).repos.length);
}

/** waitsElsewhere narrowed by the group, status and search filters, which apply to the items waited for. */
export const waitsMatching = (index, state) => {
  const matches = itemFilter(state);
  return waitsElsewhere(index, state.repo).filter((w) => matches(w.item));
};

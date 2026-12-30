// `forest group`: puts pending `pr` nodes into forests. No clock and no random numbers; every tie goes by ID, so the
// same plan gives the same forests. A merge is made only if it keeps I2, I5, I6 and I7 and a simulated run with the
// configured number of pairs does not finish later than with one forest per node.
import { dependencyEdges, filesOf, forestGraph, hasForests, joinForLinks, membersOf, openForests, pruneForests, reachableFrom, repoOf, retree } from './forest.mjs';
import { err, idCompare, ok } from './result.mjs';

/** Assumed work of a node in agent stints, and the cost of starting, reviewing and merging one forest. */
const WORK = { 'minor-set': 0.5, 'few-medium': 1, large: 2 };
const PER_FOREST = 0.5;
/** How many forests of one bucket are kept open for further nodes. */
const OPEN = 4;

const work = (n) => WORK[n.size] ?? 1;

/** A binary heap of units: the longest way to the end first, then the smallest key. */
function heap() {
  const list = [];
  const before = (a, b) => a.rank > b.rank || (a.rank === b.rank && a.key < b.key);
  return {
    get size() { return list.length; },
    push(x) {
      let i = list.push(x) - 1;
      while (i > 0 && before(x, list[(i - 1) >> 1])) { list[i] = list[(i - 1) >> 1]; i = (i - 1) >> 1; }
      list[i] = x;
    },
    pop() {
      const [top] = list;
      const last = list.pop();
      if (!list.length) return top;
      let i = 0;
      for (;;) {
        let c = 2 * i + 1;
        if (c >= list.length) break;
        if (c + 1 < list.length && before(list[c + 1], list[c])) c += 1;
        if (!before(list[c], last)) break;
        list[i] = list[c];
        i = c;
      }
      list[i] = last;
      return top;
    },
  };
}

/**
 * The finish time of units { key, dur, files, deps: Set<key> } on `pairs` pairs, where at most `shareLimit` running units
 * write the same file. Infinity when it would be later than `limit`, or when the units form a cycle.
 */
export function simulate(units, { pairs, shareLimit }, limit = Infinity) {
  const state = new Map(units.map((u) => [u.key, { ...u, waits: 0, next: [], rank: 0 }]));
  for (const u of state.values()) for (const d of u.deps) if (state.has(d)) { u.waits += 1; state.get(d).next.push(u); }
  const order = [...state.values()].filter((u) => !u.waits);
  const left = new Map([...state.values()].map((u) => [u, u.waits]));
  for (let i = 0; i < order.length; i++) for (const n of order[i].next) { left.set(n, left.get(n) - 1); if (!left.get(n)) order.push(n); }
  if (order.length < state.size) return Infinity;
  for (let i = order.length - 1; i >= 0; i--) order[i].rank = order[i].dur + order[i].next.reduce((m, n) => Math.max(m, n.rank), 0);
  const ready = heap();
  const running = [];
  const writers = new Map();
  const parked = new Map();
  for (const u of order) if (!u.waits) ready.push(u);
  let time = 0;
  let finished = 0;
  while (finished < state.size) {
    while (ready.size && running.length < pairs) {
      const u = ready.pop();
      const full = u.files.find((f) => (writers.get(f) ?? 0) >= shareLimit);
      if (full !== undefined) {
        if (!parked.has(full)) parked.set(full, []);
        parked.get(full).push(u);
        continue;
      }
      if (time + u.rank > limit + 1e-9) return Infinity;
      for (const f of u.files) writers.set(f, (writers.get(f) ?? 0) + 1);
      running.push({ u, end: time + u.dur });
    }
    if (!running.length) return Infinity;
    time = running.reduce((m, r) => Math.min(m, r.end), Infinity);
    for (let i = running.length - 1; i >= 0; i--) {
      if (running[i].end > time) continue;
      const [{ u }] = running.splice(i, 1);
      finished += 1;
      for (const f of u.files) {
        writers.set(f, writers.get(f) - 1);
        for (const p of parked.get(f) ?? []) ready.push(p);
        parked.delete(f);
      }
      for (const n of u.next) if (--n.waits === 0) ready.push(n);
    }
  }
  return time;
}

/** A forest may be changed or dissolved only when it is not pinned and no member has been started. */
const isOpen = (forest, list) => !forest.pinned && list.every((n) => n.status === 'pending');

/** Dissolve the unpinned forests on every dependency cycle, so their nodes are placed again. */
function breakCycles(state) {
  const dissolved = [];
  for (;;) {
    if (!hasForests(state.plan)) return ok(dissolved);
    const graph = forestGraph(state.plan, state.nodes);
    const members = membersOf(state.plan, state.nodes);
    const reach = new Map([...members.keys()].map((id) => [id, reachableFrom(graph, `forest ${id}`)]));
    const onCycle = [...members.keys()].filter((id) => reach.get(id).has(`forest ${id}`));
    if (!onCycle.length) return ok(dissolved);
    const free = onCycle.filter((id) => isOpen(state.plan.forests.find((f) => f.id === id), members.get(id)));
    if (!free.length) return err(`pinned or started forests alone make a cycle: ${onCycle.join(', ')}; unpin or split one of them`);
    for (const id of free) {
      dissolve(state, members.get(id));
      dissolved.push(id);
    }
    pruneForests(state);
  }
}

const dissolve = (state, list) => { for (const n of list) { delete n.forest; delete n.tree; } };

/**
 * Change `state` into the proposed grouping and report it. config: maxNodes, pairs, shareLimit, appendOnly.
 * options: { rebuild } recomputes every forest that is neither pinned nor started; otherwise only nodes without a forest
 * are placed, and existing forests never merge with each other.
 */
export function groupForests(state, config, { rebuild = false } = {}) {
  const { plan, nodes } = state;
  state.nodes = new Map([...nodes].sort((a, b) => idCompare(a[0], b[0])));
  if (hasForests(plan) && rebuild) {
    const members = membersOf(plan, state.nodes);
    for (const f of plan.forests) if (isOpen(f, members.get(f.id))) dissolve(state, members.get(f.id));
    pruneForests(state);
  }
  const broken = breakCycles(state);
  if (!broken.ok) return broken;

  const sorted = [...state.nodes.values()];
  const edges = dependencyEdges(plan, state.nodes);
  const forests = hasForests(plan) ? plan.forests : [];
  const members = hasForests(plan) ? membersOf(plan, state.nodes) : new Map();
  const loose = sorted.filter((n) => n.kind === 'pr' && n.status === 'pending' && n.forest === undefined);
  const grouped = new Set([...loose, ...[...members.values()].flat().filter((n) => n.status !== 'done')].map((n) => n.id));
  const files = filesOf(plan, config.appendOnly);
  const ownFiles = new Map(sorted.filter((n) => grouped.has(n.id)).map((n) => [n.id, files(n)]));
  const isOutside = (key) => !grouped.has(key) && (state.nodes.has(key)
    ? state.nodes.get(key).status !== 'done'
    : plan.gates.find((g) => `gate ${g.id}` === key)?.open !== false);

  // What each grouped node needs among the grouped ones, also by way of nodes outside every forest.
  const needs = new Map([...grouped].map((id) => {
    const found = new Set();
    const seen = new Set();
    const stack = [...(edges.get(id) ?? [])];
    while (stack.length) {
      const key = stack.pop();
      if (seen.has(key)) continue;
      seen.add(key);
      if (grouped.has(key)) found.add(key);
      else if (isOutside(key)) stack.push(...(edges.get(key) ?? []));
    }
    found.delete(id);
    return [id, found];
  }));

  // Trees of pinned forests are never joined, so no forest may need two of one of them.
  const pinned = new Set(forests.filter((f) => f.pinned).map((f) => f.id));
  const pinnedTrees = (list) => {
    const trees = new Map();
    for (const n of list) {
      for (const to of edges.get(n.id) ?? []) {
        const dep = state.nodes.get(to);
        if (dep && pinned.has(dep.forest) && dep.forest !== n.forest) trees.set(dep.forest, (trees.get(dep.forest) ?? new Set()).add(dep.tree));
      }
    }
    return [...trees].find(([, t]) => t.size > 1)?.[0];
  };

  const units = new Map();
  const unitOf = new Map();
  const addUnit = (unit) => {
    units.set(unit.key, unit);
    for (const n of unit.list) unitOf.set(n.id, unit);
  };
  // Done members are in no unit but still count in the graph of forests: each stands for its forest's point.
  const doneIn = new Map();
  const doneAt = new Map();
  for (const f of forests) {
    const list = members.get(f.id).filter((n) => n.status !== 'done');
    const done = members.get(f.id).filter((n) => n.status === 'done');
    const at = list[0]?.id ?? `forest ${f.id}`;
    for (const n of done) doneIn.set(n.id, at);
    doneAt.set(at, done);
    if (list.length) addUnit({ key: list[0].id, forest: f.id, list, size: members.get(f.id).length, repo: f.repo, isFrozen: !isOpen(f, members.get(f.id)) });
  }
  const leftOut = [];
  for (const n of loose) {
    const stuck = pinnedTrees([n]);
    if (stuck) leftOut.push({ id: n.id, why: `depends on two trees of pinned forest ${stuck}` });
    addUnit({ key: n.id, list: [n], size: 1, repo: repoOf(plan, n), isFrozen: Boolean(stuck), isLeftOut: Boolean(stuck) });
  }

  const unitDeps = (unit) => {
    const found = new Set();
    for (const n of unit.list) for (const d of needs.get(n.id)) if (unitOf.get(d) !== unit) found.add(unitOf.get(d).key);
    return found;
  };
  const simUnit = (unit, key = unit.key) => ({ key, dur: unit.list.reduce((s, n) => s + work(n), PER_FOREST), files: [...new Set(unit.list.flatMap((n) => ownFiles.get(n.id)))] });
  const current = (merged) => {
    const keyOf = (id) => (merged?.ids.has(id) ? merged.key : unitOf.get(id).key);
    const list = [...units.values()].filter((u) => !merged || (u.key !== merged.a && u.key !== merged.b));
    if (merged) list.push(merged);
    return list.map((u) => {
      const deps = new Set(u.list.flatMap((n) => [...needs.get(n.id)].map(keyOf)));
      deps.delete(u.key);
      return { ...simUnit(u), deps };
    });
  };
  const alone = simulate([...grouped].map((id) => ({ ...simUnit({ key: id, list: [state.nodes.get(id)] }), deps: needs.get(id) })), config);
  const initial = simulate(current(), config);
  const limit = Math.max(alone, Number.isFinite(initial) ? initial : 0);

  // The graph of forests with every outside node and gate as its own point, for the cycle check.
  const point = (key) => doneIn.get(key) ?? unitOf.get(key)?.key ?? key;
  const successors = (key) => {
    const inside = units.has(key) || doneAt.has(key) ? [...(units.get(key)?.list ?? []), ...(doneAt.get(key) ?? [])].map((n) => n.id) : [key];
    return inside.flatMap((id) => (edges.get(id) ?? []).map(point)).filter((k) => k !== key);
  };
  const isReachable = (from, to) => {
    const seen = new Set();
    const stack = successors(from.key).filter((k) => k !== to.key);
    while (stack.length) {
      const key = stack.pop();
      if (key === to.key) return true;
      if (seen.has(key)) continue;
      seen.add(key);
      stack.push(...successors(key));
    }
    return false;
  };
  const waitsFor = (list) => {
    const inside = new Set(list.map((n) => n.id));
    const memo = new Map();
    const walk = (id) => {
      if (memo.has(id)) return memo.get(id);
      const found = new Set();
      memo.set(id, found);
      for (const to of edges.get(id) ?? []) {
        if (inside.has(to)) for (const x of walk(to)) found.add(x);
        else if (isOutside(to)) found.add(to);
      }
      return found;
    };
    return [...new Set(list.map((n) => [...walk(n.id)].sort(idCompare).join(' ')))];
  };

  const refused = new Set();
  function tryMerge(x, y) {
    const [a, b] = x.forest !== undefined || (y.forest === undefined && idCompare(x.key, y.key) < 0) ? [x, y] : [y, x];
    if (a === b || a.isFrozen || b.isFrozen || b.forest !== undefined || a.repo !== b.repo || a.size + b.size > config.maxNodes) return null;
    const name = `${a.key} ${b.key} ${a.list.length} ${b.list.length}`;
    if (refused.has(name)) return null;
    refused.add(name);
    const list = [...a.list, ...b.list].sort((p, q) => idCompare(p.id, q.id));
    if (waitsFor(list).length > 1 || pinnedTrees(list) || isReachable(a, b) || isReachable(b, a)) return null;
    const merged = { ...a, list, size: a.size + b.size, a: a.key, b: b.key, ids: new Set(list.map((n) => n.id)) };
    if (simulate(current(merged), config, limit) > limit + 1e-9) return null;
    units.delete(b.key);
    const unit = { key: a.key, forest: a.forest, list, size: merged.size, repo: a.repo, isFrozen: false };
    addUnit(unit);
    return unit;
  }

  const levels = () => {
    const level = new Map();
    const walk = (unit) => {
      if (level.has(unit.key)) return level.get(unit.key);
      level.set(unit.key, 0);
      const value = [...unitDeps(unit)].reduce((m, k) => Math.max(m, walk(units.get(k)) + 1), 0);
      level.set(unit.key, value);
      return value;
    };
    for (const u of units.values()) walk(u);
    return level;
  };
  /** Merge within buckets: Map<bucket key, unit keys>. */
  function fill(buckets) {
    const level = levels();
    for (const [, keys] of [...buckets].sort((a, b) => idCompare(a[0], b[0]))) {
      const list = [...new Set(keys.map((k) => unitOf.get(k).key))].sort((a, b) => level.get(a) - level.get(b) || idCompare(a, b));
      const open = [];
      for (const key of list) {
        const unit = unitOf.get(key);
        let at = 0;
        while (at < open.length && !tryMerge(unitOf.get(open[at]), unit)) at += 1;
        if (at === open.length) open.push(unit.key);
        else open[at] = unitOf.get(unit.list[0].id).key;
        const full = open.findIndex((k) => unitOf.get(k).size >= config.maxNodes);
        if (full >= 0) open.splice(full, 1);
        if (open.length > OPEN) open.shift();
      }
    }
  }
  const bucketed = (keysOf) => {
    const buckets = new Map();
    for (const unit of units.values()) {
      if (unit.isLeftOut) continue;
      for (const key of keysOf(unit)) {
        const name = `${unit.repo}|${waitsFor(unit.list).join('/')}|${key}`;
        if (!buckets.has(name)) buckets.set(name, []);
        buckets.get(name).push(unit.key);
      }
    }
    return buckets;
  };

  // Best first: pure chains, shared files, the same dependencies, the same group.
  const dependents = new Map();
  for (const u of units.values()) for (const d of unitDeps(u)) dependents.set(d, [...(dependents.get(d) ?? []), u.key]);
  for (const id of [...grouped].sort(idCompare)) {
    const child = unitOf.get(id);
    const [parent, ...others] = unitDeps(child);
    if (parent === undefined || others.length) continue;
    const users = new Set((dependents.get(parent) ?? []).map((k) => unitOf.get(k).key));
    if (users.size <= 1) tryMerge(unitOf.get(parent), child);
  }
  fill(bucketed((u) => [...new Set(u.list.flatMap((n) => ownFiles.get(n.id)))]));
  fill(bucketed((u) => [[...unitDeps(u)].sort(idCompare).join(' ')]));
  fill(bucketed((u) => [u.list[0].group]));

  // Write the result into the state.
  const placed = [];
  const touched = [];
  for (const unit of [...units.values()].sort((a, b) => idCompare(a.key, b.key))) {
    if (unit.isLeftOut) continue;
    let { forest } = unit;
    const added = unit.list.filter((n) => n.forest === undefined);
    if (!added.length) continue;
    if (forest === undefined) {
      openForests(plan);
      const base = `F-${unit.key.replace(/#/g, '.')}`.slice(0, 56);
      forest = base;
      for (let i = 2; plan.forests.some((f) => f.id === forest); i++) forest = `${base}.${i}`;
      plan.forests.push({ id: forest, title: unit.list[0].title, repo: unit.repo, pinned: false });
    }
    for (const n of added) Object.assign(n, { forest, tree: n.id });
    touched.push(forest);
    placed.push({ forest, nodes: added.map((n) => n.id) });
  }
  let joins = [];
  if (hasForests(plan)) {
    plan.forests.sort((a, b) => idCompare(a.id, b.id));
    retree(plan, state.nodes, touched);
    joins = joinForLinks(plan, state.nodes, pinned);
  }

  const final = current();
  const finish = simulate(final, config);
  const chain = new Map();
  const links = new Map(final.map((x) => [x.key, x.deps]));
  const reach = new Map(final.map((u) => [u.key, reachableFrom(links, u.key)]));
  const depth = (key) => {
    if (!chain.has(key)) { chain.set(key, 1); chain.set(key, 1 + [...links.get(key)].reduce((m, d) => Math.max(m, depth(d)), 0)); }
    return chain.get(key);
  };
  let conflicts = 0;
  for (let i = 0; i < final.length; i++) {
    for (let j = i + 1; j < final.length; j++) {
      const [a, b] = [final[i], final[j]];
      if (a.files.some((f) => b.files.includes(f)) && !reach.get(a.key).has(b.key) && !reach.get(b.key).has(a.key)) conflicts += 1;
    }
  }
  const extraWaits = [...units.values()].flatMap((u) => {
    const all = [...unitDeps(u)];
    return u.list.filter((n) => all.some((k) => ![...needs.get(n.id)].some((d) => unitOf.get(d).key === k)) && u.list.length > 1).map((n) => n.id);
  }).sort(idCompare);
  const users = new Map();
  for (const n of loose) for (const f of ownFiles.get(n.id)) users.set(f, [...(users.get(f) ?? []), n.id]);
  const proposals = [...users].filter(([, ids]) => ids.length > config.maxNodes).sort((a, b) => idCompare(a[0], b[0])).map(([path, ids]) => ({ path, nodes: ids }));
  return ok({
    pairs: final.length,
    chain: final.reduce((m, u) => Math.max(m, depth(u.key)), 0),
    finish,
    ungrouped: alone,
    conflicts,
    extraWaits,
    placed,
    dissolved: broken.value,
    joins,
    leftOut,
    promote: proposals,
  });
}

// Forests: named sets of open `pr` nodes of one repository that are built as one unit. Membership is stored on the nodes
// (`forest`, `tree`) and in plan.forests; links, inputs, conflicts and size are computed here. The checks are I1 to I8.
import fs from 'node:fs';
import path from 'node:path';
import { nodeRepos } from './repos.mjs';
import { attempt, err, idCompare } from './result.mjs';
import { baseSchema, FOREST_SCHEMA_VERSION } from './requirements.mjs';
import { buildSchedule } from './schedule.mjs';
import { stringify } from './store.mjs';

export const FOREST_DEFAULTS = Object.freeze({ maxNodes: 4, hardMax: 6, pairs: 40, shareLimit: 3, appendOnly: [] });
export const forestConfig = (policy) => ({ ...FOREST_DEFAULTS, ...(policy?.forests ?? {}) });
export const hasForests = (plan) => plan.schema === FOREST_SCHEMA_VERSION && Array.isArray(plan.forests);
const cmp = (a, b) => idCompare(a, b);

/** Members of each listed forest, in ID order. A forest that no node names has an empty list. */
export function membersOf(plan, nodes) {
  const out = new Map([...(plan.forests ?? [])].map((f) => [f.id, []]).sort((a, b) => cmp(a[0], b[0])));
  for (const n of [...nodes.values()].sort((a, b) => cmp(a.id, b.id))) if (n.forest !== undefined && out.has(n.forest)) out.get(n.forest).push(n);
  return out;
}

export const repoOf = (plan, node) => [...nodeRepos(plan, node)].sort().join('+');

/** Direct dependencies of every node and gate, gate holds included: Map<key, key[]>. */
export function dependencyEdges(plan, nodes) {
  return new Map([...buildSchedule(plan, nodes).edges].map(([from, edges]) => [from, [...new Set(edges.map(({ to }) => to))].filter((to) => to !== from).sort(cmp)]));
}

const isUnfinished = (plan, nodes, key) => (nodes.has(key)
  ? nodes.get(key).status !== 'done'
  : !(key.startsWith('gate ') && plan.gates.find((g) => `gate ${g.id}` === key)?.open === false));

const globRe = (glob) => new RegExp(`(^|/|:)${glob.replace(/[.+^${}()|[\]\\?]/g, '\\$&').replace(/\*\*|\*/g, (s) => (s === '**' ? '.*' : '[^/:]*'))}($|/)`);

/** A function from a node to the files it changes, as `repo:path`, leaving out files where writers only append. */
export function filesOf(plan, appendOnly = []) {
  const skip = appendOnly.map(globRe);
  return (node) => {
    const own = nodeRepos(plan, node)[0] ?? '';
    return [...new Set(node.paths.map((p) => {
      const clean = p.replace(/\\/g, '/').replace(/\/+$/, '');
      return /^[^/]+:|^[^:]+\/[^:]+:/.test(clean) ? clean : `${own}:${clean}`;
    }))].filter((p) => !skip.some((re) => re.test(p))).sort();
  };
}

/** The graph of forests: each forest is one point, every other node or gate its own. */
export function forestGraph(plan, nodes, edges = dependencyEdges(plan, nodes)) {
  const listed = new Set((plan.forests ?? []).map((f) => f.id));
  const point = (key) => (listed.has(nodes.get(key)?.forest) ? `forest ${nodes.get(key).forest}` : key);
  const graph = new Map();
  for (const [from, tos] of edges) {
    const p = point(from);
    if (!graph.has(p)) graph.set(p, new Set());
    for (const to of tos) if (point(to) !== p) graph.get(p).add(point(to));
  }
  return graph;
}

/** The shortest path from a successor of `start` back to it, or null. */
function pathBack(graph, start) {
  const from = new Map();
  const queue = [start];
  for (let i = 0; i < queue.length; i++) {
    for (const next of [...(graph.get(queue[i]) ?? [])].sort(cmp)) {
      if (next === start) {
        const way = [start];
        for (let at = queue[i]; at !== start; at = from.get(at)) way.unshift(at);
        return [start, ...way];
      }
      if (!from.has(next)) { from.set(next, queue[i]); queue.push(next); }
    }
  }
  return null;
}

export function reachableFrom(graph, start) {
  const seen = new Set();
  const stack = [start];
  while (stack.length) for (const next of graph.get(stack.pop()) ?? []) if (!seen.has(next)) { seen.add(next); stack.push(next); }
  return seen;
}

/** Which trees of each parent forest a child forest depends on: Map<child, Map<parent, Set<tree>>>. */
export function linksOf(plan, nodes, edges = dependencyEdges(plan, nodes)) {
  const members = membersOf(plan, nodes);
  const links = new Map();
  for (const [child, list] of members) {
    const parents = new Map();
    for (const n of list) {
      for (const to of edges.get(n.id) ?? []) {
        const dep = nodes.get(to);
        if (!dep || dep.forest === child || !members.has(dep.forest)) continue;
        if (!parents.has(dep.forest)) parents.set(dep.forest, new Set());
        parents.get(dep.forest).add(dep.tree);
      }
    }
    links.set(child, parents);
  }
  return links;
}

/**
 * What each unfinished member waits for outside every forest, taking the members before it into account:
 * Map<node ID, sorted keys>.
 */
export function inputsOf(plan, nodes, list, edges) {
  const listed = new Set((plan.forests ?? []).map((f) => f.id));
  const inside = new Set(list.map((n) => n.id));
  const memo = new Map();
  const walk = (id) => {
    if (memo.has(id)) return memo.get(id);
    const found = new Set();
    memo.set(id, found);
    for (const to of edges.get(id) ?? []) {
      if (inside.has(to)) for (const x of walk(to)) found.add(x);
      else if (!listed.has(nodes.get(to)?.forest) && isUnfinished(plan, nodes, to)) found.add(to);
    }
    return found;
  };
  return new Map(list.filter((n) => n.status !== 'done').map((n) => [n.id, [...walk(n.id)].sort(cmp)]));
}

/** Findings for I1 to I8, in the shape of `check`. A plan without forests has none. */
export function forestFindings(plan, nodes, config = FOREST_DEFAULTS) {
  if (!hasForests(plan)) return [];
  const out = [];
  const add = (level, code, message, forest, id) => out.push({ level, code, message, ...(forest ? { forest } : {}), ...(id ? { id } : {}) });
  const forests = new Map(plan.forests.map((f) => [f.id, f]));
  const members = membersOf(plan, nodes);
  for (const n of nodes.values()) {
    if (n.forest === undefined) {
      if (n.kind === 'pr' && n.status === 'pending') add('warning', 'forest-missing', `${n.id}: a pending pr node is in no forest`, undefined, n.id);
      continue;
    }
    if (!forests.has(n.forest)) add('error', 'forest-member', `${n.id} names forest ${n.forest}, which plan.json does not list`, n.forest, n.id);
    else if (n.kind !== 'pr') add('error', 'forest-member', `${n.id} is a ${n.kind} node; only pr nodes may be in a forest`, n.forest, n.id);
  }
  const edges = dependencyEdges(plan, nodes);
  const graph = forestGraph(plan, nodes, edges);
  const onCycle = new Set();
  for (const [id, list] of members) {
    if (!list.length) { add('error', 'forest-member', `forest ${id} has no members`, id); continue; }
    const way = onCycle.has(`forest ${id}`) ? null : pathBack(graph, `forest ${id}`);
    if (way) {
      for (const p of way) onCycle.add(p);
      add('error', 'forest-cycle', `forest dependency cycle: ${way.join(' -> ')}`, id);
    }
    for (const n of list) {
      for (const to of edges.get(n.id) ?? []) {
        const dep = nodes.get(to);
        if (dep?.forest === id && dep.tree !== n.tree) add('error', 'forest-tree', `forest ${id}: ${n.id} (tree ${n.tree}) depends on ${to} (tree ${dep.tree}); a dependency cannot join two trees`, id, n.id);
      }
    }
    const repos = [...new Set(list.map((n) => repoOf(plan, n)))];
    const { repo, pinned, reason } = forests.get(id);
    if (repos.length > 1 || (repo !== undefined && repos[0] !== repo)) add('error', 'forest-repo', `forest ${id}: members have different repositories (${[...new Set([...(repo === undefined ? [] : [repo]), ...repos])].map((r) => r || 'none').join(', ')})`, id);
    const waits = inputsOf(plan, nodes, list, edges);
    const kinds = new Map([...waits].map(([node, keys]) => [keys.join(', ') || 'nothing', node]));
    if (kinds.size > 1) add('warning', 'forest-inputs', `forest ${id}: members wait for different inputs (${[...kinds].map(([keys, node]) => `${node}: ${keys}`).join('; ')})`, id);
    if (list.length > config.hardMax && !(pinned && reason)) add('warning', 'forest-size', `forest ${id} has ${list.length} nodes, over the hard limit of ${config.hardMax}; split it or pin it with a reason`, id);
    else if (list.length > config.maxNodes && !(pinned && reason)) add('warning', 'forest-size', `forest ${id} has ${list.length} nodes, over ${config.maxNodes}`, id);
  }
  for (const [child, parents] of linksOf(plan, nodes, edges)) {
    for (const [parent, trees] of parents) {
      if (trees.size > 1) add('error', 'forest-link', `forest ${child} depends on ${trees.size} trees of forest ${parent} (${[...trees].sort(cmp).join(', ')}); join them`, child);
    }
  }
  const files = filesOf(plan, config.appendOnly);
  const users = new Map();
  for (const [id, list] of members) {
    for (const n of list) if (n.status !== 'done') for (const f of files(n)) users.set(f, (users.get(f) ?? new Set()).add(id));
  }
  const reach = new Map();
  const after = (a, b) => {
    if (!reach.has(a)) reach.set(a, reachableFrom(graph, `forest ${a}`));
    return reach.get(a).has(`forest ${b}`);
  };
  const told = new Set();
  for (const [file, ids] of [...users].sort((a, b) => cmp(a[0], b[0]))) {
    const list = [...ids].sort(cmp);
    for (let i = 0; i < list.length; i++) {
      for (let j = i + 1; j < list.length; j++) {
        const pair = `${list[i]} ${list[j]}`;
        if (told.has(pair) || after(list[i], list[j]) || after(list[j], list[i])) continue;
        told.add(pair);
        add('warning', 'forest-files', `forests ${list[i]} and ${list[j]} change ${file} and neither comes before the other`, list[i]);
      }
    }
  }
  return out;
}

/** Members in build order: dependencies first, one tree after the other where possible, ties by ID. */
export function buildOrder(list, edges) {
  const left = new Map(list.map((n) => [n.id, n]));
  const order = [];
  let tree;
  while (left.size) {
    const free = [...left.values()].filter((n) => (edges.get(n.id) ?? []).every((d) => !left.has(d)));
    const pool = free.length ? free : [...left.values()];
    const next = pool.sort((a, b) => Number(b.tree === tree) - Number(a.tree === tree) || cmp(a.id, b.id))[0];
    tree = next.tree;
    order.push(next);
    left.delete(next.id);
  }
  return order;
}

/** Name every tree after its first node: connected members, and members that share a tree name, form one tree. */
export function retree(plan, nodes, forestIds) {
  const edges = dependencyEdges(plan, nodes);
  for (const [id, list] of membersOf(plan, nodes)) {
    if (forestIds && !forestIds.includes(id)) continue;
    const parent = new Map(list.map((n) => [n.id, n.id]));
    const root = (x) => (parent.get(x) === x ? x : root(parent.get(x)));
    const union = (a, b) => { const [x, y] = [root(a), root(b)].sort(cmp); parent.set(y, x); };
    const named = new Map();
    for (const n of list) {
      if (named.has(n.tree)) union(n.id, named.get(n.tree));
      else named.set(n.tree, n.id);
      for (const to of edges.get(n.id) ?? []) if (parent.has(to)) union(n.id, to);
    }
    for (const n of list) n.tree = root(n.id);
  }
}

/** Join the trees of a parent forest that one child needs together (I4). Returns the lines to print. */
export function joinForLinks(plan, nodes, kept = new Set()) {
  const joins = [];
  for (const [child, parents] of [...linksOf(plan, nodes)]) {
    for (const [parent, trees] of parents) {
      const list = membersOf(plan, nodes).get(parent);
      // A join made for an earlier child may already cover these trees, under the name it got.
      const now = [...new Set(linksOf(plan, nodes).get(child).get(parent))].sort(cmp);
      if (kept.has(parent) || trees.size < 2 || now.length < 2) continue;
      for (const n of list) if (now.includes(n.tree)) n.tree = now[0];
      retree(plan, nodes, [parent]);
      joins.push(`joined trees ${now.join(' and ')} of forest ${parent}, because forest ${child} needs them together`);
    }
  }
  return joins;
}

/** Back to the old schema when no forest is left, and drop forests that no node names. */
export function pruneForests(state) {
  const { plan, nodes } = state;
  if (!hasForests(plan)) return;
  const used = new Set([...nodes.values()].map((n) => n.forest));
  plan.forests = plan.forests.filter((f) => used.has(f.id)).sort((a, b) => cmp(a.id, b.id));
  if (plan.forests.length) return;
  plan.schema = baseSchema(plan);
  delete plan.forests;
  delete plan.forestBase;
}

/** Make the plan able to hold forests. */
export function openForests(plan) {
  if (plan.schema === FOREST_SCHEMA_VERSION) return;
  plan.forestBase = plan.schema;
  plan.schema = FOREST_SCHEMA_VERSION;
  plan.forests = [];
}

/**
 * Write a copy of the plan without forests, at the schema it had before. Files that hold nothing of forests are copied
 * byte for byte; the revision log loses its forest entries.
 */
export function forestOff(dir, out) {
  const target = path.resolve(out);
  if (fs.existsSync(target) && fs.readdirSync(target).length) return err(`${out} is not empty; name a new folder`);
  const read = (file) => fs.readFileSync(path.join(dir, file));
  const parse = (bytes) => JSON.parse(bytes.toString('utf8').replace(/^\p{Cf}/u, ''));
  return attempt(() => {
    const plan = parse(read('plan.json'));
    if (plan.schema !== FOREST_SCHEMA_VERSION) throw new Error('the plan has no forests');
    plan.schema = plan.forestBase;
    delete plan.forestBase;
    delete plan.forests;
    plan.revisions = plan.revisions.filter((r) => !r.op.startsWith('forest-') || r.op === 'forest-promote');
    fs.mkdirSync(path.join(target, 'nodes'), { recursive: true });
    fs.writeFileSync(path.join(target, 'plan.json'), stringify(plan));
    let count = 0;
    for (const file of fs.readdirSync(path.join(dir, 'nodes')).filter((f) => f.endsWith('.json')).sort()) {
      const bytes = read(path.join('nodes', file));
      const node = parse(bytes);
      const isMember = node.forest !== undefined;
      delete node.forest;
      delete node.tree;
      count += 1;
      fs.writeFileSync(path.join(target, 'nodes', file), isMember ? stringify(node) : bytes);
    }
    if (fs.existsSync(path.join(dir, 'policy.json'))) {
      const bytes = read('policy.json');
      const policy = parse(bytes);
      const isForest = policy.forests !== undefined;
      delete policy.forests;
      if (!isForest) fs.writeFileSync(path.join(target, 'policy.json'), bytes);
      else if (Object.keys(policy).some((k) => k !== 'schema')) fs.writeFileSync(path.join(target, 'policy.json'), stringify(policy));
    }
    return { out: target, nodes: count, schema: plan.schema };
  });
}


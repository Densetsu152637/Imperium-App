// Forest edits. Each function takes a state the caller cloned and returns a Result of { text, data }. Afterwards `settle`
// refuses an edit that breaks I1, I2, I3 or I5 and joins trees where only I4 broke.
import { baseSchema } from './requirements.mjs';
import { dependencyEdges, filesOf, forestFindings, hasForests, joinForLinks, membersOf, openForests, pruneForests, repoOf, retree } from './forest.mjs';
import { logRevision } from './ops.mjs';
import { err, idCompare, ok, uniqSorted } from './result.mjs';
import { gateCovers } from './schedule.mjs';
import { ID_RE, newNode } from './schema.mjs';
import { isReservedSlug, slug } from './store.mjs';

const errorsOf = (state) => forestFindings(state.plan, state.nodes).filter((f) => f.level === 'error');

/** Apply the forest rules to an edited state: the lines of the joins made, or why the edit is refused. */
export function settle(before, after) {
  if (!hasForests(after.plan)) return ok([]);
  pruneForests(after);
  const old = new Set(errorsOf(before).map((f) => f.message));
  const fresh = () => errorsOf(after).filter((f) => !old.has(f.message));
  const joins = fresh().some((f) => f.code === 'forest-link') ? joinForLinks(after.plan, after.nodes) : [];
  const [wrong] = fresh();
  return wrong ? err(`that would break the forests: ${wrong.message}; nothing was written`) : ok(joins);
}

/** After the alias map changed, give every forest the name its members now share; members that differ stay an error. */
export function renameForestRepos(state) {
  if (!hasForests(state.plan)) return;
  const members = membersOf(state.plan, state.nodes);
  state.plan.forests = state.plan.forests.map((forest) => {
    const names = new Set(members.get(forest.id).map((n) => repoOf(state.plan, n)));
    return names.size === 1 ? { ...forest, repo: [...names][0] } : forest;
  });
}

const forestOf = (state, id) => state.plan.forests?.find((f) => f.id === id);
const memberList = (state, id) => membersOf(state.plan, state.nodes).get(id);

function newForestProblem(state, id) {
  if (!ID_RE.test(id ?? '')) return 'give the forest an ID';
  if (forestOf(state, id)) return `forest ${id} already exists`;
  return '';
}

/** Nodes that may join a forest: known, of kind pr, and not done. */
function candidates(state, ids) {
  if (!ids.length || new Set(ids).size !== ids.length) return err('name one or more different nodes');
  for (const id of ids) {
    const n = state.nodes.get(id);
    if (!n) return err(`no node ${id}`);
    if (n.kind !== 'pr') return err(`${id} is a ${n.kind} node; only pr nodes may be in a forest`);
    if (n.status === 'done') return err(`${id} is done`);
  }
  return ok(ids.map((id) => state.nodes.get(id)));
}

function createForest(state, id, list, title) {
  openForests(state.plan);
  state.plan.forests.push({ id, title: title?.trim() || list[0].title, repo: repoOf(state.plan, list[0]), pinned: false });
  state.plan.forests.sort((a, b) => idCompare(a.id, b.id));
  // Members that already have a tree keep it, so trees joined by hand stay whole.
  for (const n of list) Object.assign(n, { forest: id, tree: n.tree ?? n.id });
  retree(state.plan, state.nodes, [id]);
}

const done = (state, ctx, action, note, data) => {
  logRevision(state, ctx.now, `forest-${action}`, note);
  return ok({ text: note, data });
};

function add(state, ctx, [id, ...ids], f) {
  const problem = newForestProblem(state, id);
  if (problem) return err(problem);
  const list = candidates(state, ids);
  if (!list.ok) return list;
  const member = list.value.find((n) => n.forest !== undefined);
  if (member) return err(`${member.id} is already in forest ${member.forest}; use forest move`);
  createForest(state, id, list.value, f.title);
  return done(state, ctx, 'add', `added forest ${id} with ${ids.join(', ')}`, { forest: id, nodes: ids });
}

function setField(state, ctx, [id, field, value]) {
  const forest = forestOf(state, id);
  if (!forest) return err(`no forest ${id}`);
  if (!['title', 'branch', 'pr'].includes(field) || !value?.trim()) return err('forest set takes <F> title|branch|pr <value>');
  forest[field] = value.trim();
  return done(state, ctx, 'set', `set ${field} of forest ${id}`, { forest: id });
}

function pin(isPinned) {
  return (state, ctx, [id], f) => {
    const forest = forestOf(state, id);
    if (!forest) return err(`no forest ${id}`);
    if (isPinned && !f.reason?.trim()) return err('forest pin needs --reason <why>');
    forest.pinned = isPinned;
    if (isPinned) forest.reason = f.reason.trim();
    else delete forest.reason;
    const action = isPinned ? 'pin' : 'unpin';
    return done(state, ctx, action, `${action}ned forest ${id}${isPinned ? `: ${forest.reason}` : ''}`, { forest: id });
  };
}

function remove(state, ctx, [id]) {
  if (!forestOf(state, id)) return err(`no forest ${id}`);
  for (const n of memberList(state, id)) { delete n.forest; delete n.tree; }
  pruneForests(state);
  return done(state, ctx, 'rm', `removed forest ${id}`, { forest: id });
}

function move(state, ctx, ids, f) {
  if (!forestOf(state, f.to)) return err(f.to ? `no forest ${f.to}` : 'forest move needs --to <F>');
  const list = candidates(state, ids);
  if (!list.ok) return list;
  const from = [...new Set(list.value.map((n) => n.forest).filter((x) => x !== undefined))];
  for (const n of list.value) Object.assign(n, { forest: f.to, tree: n.id });
  retree(state.plan, state.nodes, [f.to, ...from]);
  return done(state, ctx, 'move', `moved ${ids.join(', ')} to forest ${f.to}`, { forest: f.to, nodes: ids });
}

function join(state, ctx, [id, first, second]) {
  if (!forestOf(state, id)) return err(`no forest ${id}`);
  const list = memberList(state, id);
  const unknown = [first, second].find((t) => !list.some((n) => n.tree === t));
  if (unknown !== undefined || first === second) return err(`forest join takes two different trees of ${id}: ${uniqSorted(list.map((n) => n.tree)).join(', ')}`);
  for (const n of list) if (n.tree === second) n.tree = first;
  retree(state.plan, state.nodes, [id]);
  return done(state, ctx, 'join', `joined trees ${first} and ${second} of forest ${id}`, { forest: id });
}

function split(state, ctx, [id], f) {
  const forest = forestOf(state, id);
  if (!forest) return err(`no forest ${id}`);
  const problem = newForestProblem(state, f.as);
  if (problem) return err(problem);
  const list = memberList(state, id);
  const moved = list.filter((n) => f.trees.includes(n.tree));
  const unknown = f.trees.find((t) => !list.some((n) => n.tree === t));
  if (unknown !== undefined || !moved.length || moved.length === list.length) return err(`forest split moves some whole trees of ${id}: ${uniqSorted(list.map((n) => n.tree)).join(', ')}`);
  createForest(state, f.as, moved, f.title);
  return done(state, ctx, 'split', `split forest ${id}: ${moved.map((n) => n.id).join(', ')} are now forest ${f.as}`, { forest: f.as, from: id });
}

/** A new node in a parent forest takes over a shared file and the named acceptance items; every source depends on it. */
function promote(state, ctx, [id], f) {
  if (!ID_RE.test(id ?? '') || isReservedSlug(id)) return err('give the new node an ID');
  const taken = [...state.nodes.values()].some((n) => slug(n.id) === slug(id) || n.aliases.includes(id)) || state.plan.moves.some((m) => m.id === id || m.aliases?.includes(id));
  if (taken) return err(`${id} is already taken`);
  if (forestOf(state, id)) return err(`forest ${id} already exists`);
  if (!f.path || !f.title?.trim() || !f.from.length) return err('forest promote needs --from <NODE,...>, --path <p>, --title <t> and --part <NODE>=<n,...>');
  const list = candidates(state, f.from);
  if (!list.ok) return list;
  const sources = list.value;
  const busy = sources.find((n) => n.status !== 'pending');
  if (busy) return err(`${busy.id} is ${busy.status}; only pending nodes are promoted from`);
  const repos = new Set(sources.map((n) => repoOf(state.plan, n)));
  if (repos.size > 1) return err('the sources of a promotion need the same repository');
  const picked = new Map();
  for (const part of f.parts) {
    const m = /^([^=]+)=([0-9, ]+)$/.exec(part);
    const node = m && sources.find((n) => n.id === m[1]);
    if (!node || picked.has(node)) return err(`--part must name each source once as <NODE>=1,2 (got ${part})`);
    const numbers = uniqSorted(m[2].split(',').filter((x) => x.trim()).map((x) => String(Number(x)))).map(Number);
    if (numbers.some((i) => i < 1 || i > node.acceptance.length)) return err(`${node.id} has items 1 to ${node.acceptance.length}`);
    if (numbers.length >= node.acceptance.length) return err(`${node.id} must keep at least one acceptance item`);
    picked.set(node, numbers);
  }
  if (!picked.size) return err('forest promote needs at least one --part');
  const keep = f.keep ?? [];
  const stranger = keep.find((x) => !f.from.includes(x));
  if (stranger !== undefined) return err(`--keep names sources only; ${stranger} is not in --from`);
  // The new node waits for everything that a node giving items waits for, so no item is offered early.
  const edges = dependencyEdges(state.plan, state.nodes);
  const waits = uniqSorted([...picked.keys()].flatMap((n) => edges.get(n.id) ?? []));
  const files = filesOf(state.plan);
  const fileOf = (n, p) => files({ ...n, paths: [p] })[0];
  const paths = new Set();
  const items = [];
  for (const n of sources) {
    const numbers = picked.get(n) ?? [];
    items.push(...n.acceptance.filter((_, i) => numbers.includes(i + 1)));
    n.acceptance = n.acceptance.filter((_, i) => !numbers.includes(i + 1));
    const shared = n.paths.filter((p) => fileOf(n, p) === fileOf(n, f.path));
    for (const p of shared) paths.add(p);
    if (!keep.includes(n.id)) n.paths = n.paths.filter((p) => !shared.includes(p));
    n.depends = uniqSorted([...n.depends, id]);
  }
  if (!paths.size) return err(`no source changes ${f.path}`);
  const secure = sources.find((n) => n.security && picked.has(n));
  const made = newNode({
    id, title: f.title.trim(), group: sources[0].group, size: 'few-medium', repos: [...sources[0].repos], paths: [...paths], acceptance: items,
    security: Boolean(secure), securityReason: secure?.securityReason ?? '', depends: waits.filter((key) => !key.startsWith('gate ')),
  });
  for (const gate of state.plan.gates) if (waits.includes(`gate ${gate.id}`) && !gateCovers(gate, made)) gate.nodes = uniqSorted([...gate.nodes, id]);
  state.nodes.set(id, made);
  createForest(state, id, [made], f.title);
  return done(state, ctx, 'promote', `promoted ${f.path} into ${id} (${items.length} acceptance item(s), schema ${baseSchema(state.plan)} rules)`, { id, from: f.from, items: items.length });
}

export const FOREST_EDITS = { add, set: setField, pin: pin(true), unpin: pin(false), rm: remove, move, join, split, promote };

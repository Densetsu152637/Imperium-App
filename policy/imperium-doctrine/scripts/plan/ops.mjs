// Plan edits. Each function takes a state ({ plan, nodes: Map }) that the caller cloned, changes it in place and
// returns a Result of { text, data }; on an error the caller discards the clone, so nothing is half-applied.
import { howToDeclare, looksExternal, splitRef } from './external-ref.mjs';
import { buildSchedule, gateKey } from './schedule.mjs';
import { err, idCompare, ok, uniqSorted } from './result.mjs';
import { retree } from './forest.mjs';
import { needsRequirementsSchema } from './requirements.mjs';
import { GROUP_RE, ID_RE, KINDS, REF_RE, SIZES, STATUSES, isDay, newNode, settleCheckoff } from './schema.mjs';
import { isReservedSlug, slug } from './store.mjs';

const SIZE_RANK = Object.fromEntries(SIZES.map((s, i) => [s, i]));
const day = (now) => now.toISOString().slice(0, 10);
const cycleOf = ({ plan, nodes }) => buildSchedule(plan, nodes).findings.find(({ code }) => code === 'cycle' || code === 'gate-cycle');
const normPath = (p) => p.replace(/\\/g, '/');

/** Forget what was confirmed about nodes whose work is no longer what it was. */
function dropDelivery(state, ids) {
  if (!state.plan.delivery) return;
  state.plan.delivery = Object.fromEntries(Object.entries(state.plan.delivery).filter(([id]) => !ids.includes(id)));
}

/** Append a revision-log entry to the plan. */
export function logRevision(state, now, op, note, extra = {}) {
  const rev = state.plan.revisions.reduce((m, r) => Math.max(m, r.rev), 0) + 1;
  state.plan.revisions.push({ rev, date: day(now), op, note, ...extra });
}

/** Every ID the plan already knows: node IDs, aliases, moved IDs, and the file names they would take. */
function idTaken(state, id) {
  const s = slug(id);
  if (isReservedSlug(id)) return `${id} would be the file nodes/${s}.json, a reserved device name on Windows; choose another ID`;
  for (const n of state.nodes.values()) {
    if (n.id === id || n.aliases.includes(id) || slug(n.id) === s) return `${id} is already a node ID or alias (${n.id})`;
  }
  if (state.plan.moves.some((m) => m.id === id || (m.aliases ?? []).includes(id))) return `${id} was moved to an issue and cannot be reused`;
  return '';
}

function ensureGroup(state, id) {
  if (!GROUP_RE.test(id)) return err(`invalid group ${id}`);
  if (!state.plan.groups.some((g) => g.id === id)) state.plan.groups.push({ id, title: id });
  return ok(null);
}

/** Why a new dependency is refused, or ''. A node of another plan needs only a declared name; nothing is read here. */
function badDependency(state, d) {
  if (state.nodes.has(d)) return '';
  const other = splitRef(state.plan, d);
  if (other) return ID_RE.test(other.id) ? '' : `${d} names no node ID after the colon`;
  return looksExternal(d, ID_RE) ? howToDeclare(d) : `unknown dependency ${d}`;
}

const item = (text, origin) => ({ text, done: false, origin });

/** Add a node. f: id, title, group, kind, status, size, security, reason, repos, paths, depends, accept, notes. */
export function addNode(state, f) {
  if (!ID_RE.test(f.id ?? '')) return err('give a node ID (letters, digits, . _ / - and an optional #number suffix; at most 60 characters)');
  const taken = idTaken(state, f.id);
  if (taken) return err(taken);
  if (!f.title?.trim()) return err('add needs --title');
  if (f.kind && !KINDS.includes(f.kind)) return err(`kind must be one of ${KINDS.join(', ')}`);
  if (f.size && !SIZES.includes(f.size)) return err(`size must be one of ${SIZES.join(', ')}`);
  if (f.status && !STATUSES.includes(normStatus(f.status))) return err(`status must be one of ${STATUSES.join(', ')}`);
  for (const d of f.depends ?? []) {
    const bad = badDependency(state, d);
    if (bad) return err(bad);
  }
  if (f.security && !f.reason?.trim()) return err('--security needs --reason');
  if (f.requested !== undefined && !isDay(f.requested)) return err('--requested needs the date the owner asked, YYYY-MM-DD');
  const group = f.group || 'default';
  const g = ensureGroup(state, group);
  if (!g.ok) return g;
  const node = newNode({
    id: f.id, title: f.title.trim(), group, kind: f.kind || 'pr', status: f.status ? normStatus(f.status) : 'pending', size: f.size || null,
    security: Boolean(f.security), securityReason: f.security ? f.reason.trim() : '',
    repos: f.repos ?? [], paths: (f.paths ?? []).map(normPath), depends: f.depends ?? [],
    acceptance: (f.accept ?? []).map((t) => ({ ...item(t, f.id), ...(f.requires !== undefined && { requires: f.requires }) })), notes: f.notes ?? '',
    ...(f.requested && { requested: f.requested }),
  });
  state.nodes.set(node.id, node);
  if (f.requires !== undefined) {
    const supported = needsRequirementsSchema(state.plan);
    if (!supported.ok) return supported;
  }
  return ok({ text: `added ${node.id}`, data: { id: node.id } });
}

/** A status as typed (any case; a dash for a space) in its stored form: `in-progress` becomes `in progress`. */
export const normStatus = (v) => {
  const s = String(v).trim().toLowerCase().replace(/-/g, ' ');
  return s === 'owner deferred' ? 'owner-deferred' : s;
};

const BOOL = { true: true, false: false };
const list = (v) => v.split(',').map((x) => x.trim()).filter(Boolean);
/** Field setters of `set`: name to (node, value) returning an error message or ''. */
const SETTERS = {
  title: (n, v) => { n.title = v; return ''; },
  group: (n, v) => { n.group = v; return ''; },
  kind: (n, v) => { n.kind = v; return ''; },
  status: (n, v) => { n.status = normStatus(v); return ''; },
  size: (n, v) => { n.size = v === 'none' ? null : v; return ''; },
  security: (n, v) => (v in BOOL ? ((n.security = BOOL[v]), '') : 'security must be true or false'),
  'security-reason': (n, v) => { n.securityReason = v; return ''; },
  'blocked-reason': (n, v) => { n.blockedReason = v; return ''; },
  notes: (n, v) => { n.notes = v; return ''; },
  repos: (n, v) => { n.repos = list(v); return ''; },
  requested: (n, v) => {
    if (v === 'none') delete n.requested;
    else if (isDay(v)) n.requested = v;
    else return 'requested must be a date, YYYY-MM-DD, or none';
    return '';
  },
  paths: (n, v) => { n.paths = list(v).map(normPath); return ''; },
};
export const SETTABLE = Object.keys(SETTERS);

/**
 * Set fields on a node. pairs: [[field, value]...]; extra: { pr, issue, accept, check, uncheck, note } lists
 * (check and uncheck take 1-based acceptance item numbers) and { force }, which with a note lets a node with unticked
 * checks become `done`. The normal way to `done` is `accept`.
 */
export function setFields(state, id, pairs, extra = {}) {
  const n = state.nodes.get(id);
  if (!n) return err(`no node ${id}`);
  const before = n.status;
  for (const [k, v] of pairs) {
    if (!SETTERS[k]) return err(`cannot set ${k}; settable fields: ${SETTABLE.join(', ')}`);
    const bad = SETTERS[k](n, v);
    if (bad) return err(bad);
  }
  for (const r of extra.pr ?? []) {
    if (!REF_RE.test(r)) return err(`${r} is not a pull request reference (owner/repo#N)`);
    n.prs.push(r);
  }
  for (const r of extra.issue ?? []) {
    if (!REF_RE.test(r)) return err(`${r} is not an issue reference (owner/repo#N)`);
    n.issues.push(r);
  }
  for (const t of extra.accept ?? []) n.acceptance.push({ ...item(t, n.id), ...(extra.requires !== undefined && { requires: extra.requires }) });
  if (extra.requires !== undefined) {
    const supported = needsRequirementsSchema(state.plan);
    if (!supported.ok) return supported;
  }
  for (const [list_, done] of [[extra.check ?? [], true], [extra.uncheck ?? [], false]]) {
    for (const s of list_) {
      const i = Number(s);
      if (!Number.isInteger(i) || i < 1 || i > n.acceptance.length) return err(`${id} has no acceptance item ${s} (1 to ${n.acceptance.length})`);
      const { evidence: _e, unmet: _u, ...bare } = settleCheckoff(n.acceptance[i - 1]);
      n.acceptance[i - 1] = { ...bare, done };
    }
  }
  const unticked = n.acceptance.flatMap((a, i) => (a.done ? [] : [i + 1]));
  const finishes = pairs.some(([k]) => k === 'status') && n.status === 'done';
  if (finishes && unticked.length && !(extra.force && extra.note?.some((t) => t.trim()))) {
    return err(`${id} still has unticked checks (${unticked.join(', ')}); use accept, or say why with --force --note <why>`);
  }
  for (const t of extra.note ?? []) n.notes = n.notes ? `${n.notes}\n${t}` : t;
  // A postponed node keeps the reason it was given, through later edits.
  const keepsReason = n.status === 'blocked' || (n.status === 'owner-deferred' && before === n.status);
  if (!keepsReason && !pairs.some(([k]) => k === 'blocked-reason')) n.blockedReason = '';
  if (!n.security) n.securityReason = '';
  if (!state.plan.groups.some((g) => g.id === n.group)) {
    const g = ensureGroup(state, n.group);
    if (!g.ok) return g;
  }
  return ok({ text: `updated ${id}`, data: { id, node: n } });
}

/** Add or remove hard dependencies of a node; an add that makes a cycle is refused. */
export function editDeps(state, action, id, deps) {
  const n = state.nodes.get(id);
  if (!n) return err(`no node ${id}`);
  if (!deps.length) return err(`dep ${action} needs at least one dependency ID`);
  for (const d of deps) {
    if (action === 'add') {
      if (d === id) return err(`${id} cannot depend on itself`);
      const bad = badDependency(state, d);
      if (bad) return err(bad);
      if (!n.depends.includes(d)) n.depends.push(d);
    } else {
      if (!n.depends.includes(d)) return err(`${id} does not depend on ${d}`);
      n.depends = n.depends.filter((x) => x !== d);
    }
  }
  const cycle = action === 'add' ? cycleOf(state) : null;
  if (cycle) return err(`that would make a cycle: ${cycle.check ? cycle.message : cycle.path.join(' -> ')}`);
  return ok({ text: `${id} depends on: ${uniqSorted(n.depends).join(', ') || 'nothing'}`, data: { id, depends: uniqSorted(n.depends) } });
}

/**
 * Merge nodes into one. Refuses unless every member is pending, the kinds agree, security nodes are not mixed with
 * others and the result stays acyclic. Keeps every acceptance item tagged with its origin and records the old IDs as aliases.
 */
export function mergeNodes(state, ids, as, now) {
  const set = new Set(ids);
  if (ids.length < 2 || set.size !== ids.length) return err('merge needs two or more different node IDs');
  if (!as || !set.has(as)) return err('--as must name one of the merged nodes');
  const members = [];
  for (const id of ids) {
    const n = state.nodes.get(id);
    if (!n) return err(`no node ${id}`);
    if (n.status !== 'pending') return err(`cannot merge ${id}: its status is ${n.status} (only pending nodes merge)`);
    members.push(n);
  }
  const flagged = members.filter((m) => m.security);
  if (flagged.length && flagged.length < members.length) return err(`cannot merge: ${flagged.map((m) => m.id).join(', ')} is security-flagged and must not mix with other nodes`);
  if (new Set(members.map((m) => m.kind)).size > 1) return err('cannot merge nodes of different kinds');
  const { forest } = members[0];
  if (members.some((m) => m.forest !== forest)) return err('cannot merge nodes of different forests; move them into one forest first');
  const target = state.nodes.get(as);
  const ordered = [target, ...members.filter((m) => m !== target)];
  const merged = {
    ...target,
    depends: uniqSorted(ordered.flatMap((m) => m.depends).filter((d) => !set.has(d))),
    acceptance: ordered.flatMap((m) => m.acceptance.map((a) => ({ ...a, origin: a.origin || m.id }))),
    aliases: uniqSorted([...ordered.flatMap((m) => m.aliases), ...ids.filter((i) => i !== as)]),
    repos: uniqSorted(ordered.flatMap((m) => m.repos)),
    paths: uniqSorted(ordered.flatMap((m) => m.paths)),
    issues: uniqSorted(ordered.flatMap((m) => m.issues)),
    prs: uniqSorted(ordered.flatMap((m) => m.prs)),
    size: ordered.reduce((best, m) => (m.size && (!best || SIZE_RANK[m.size] > SIZE_RANK[best]) ? m.size : best), null),
    securityReason: uniqSorted(ordered.map((m) => m.securityReason).filter(Boolean)).join('; '),
    notes: ordered.map((m, i) => (i === 0 ? m.notes : m.notes && `[from ${m.id}] ${m.notes}`)).filter(Boolean).join('\n'),
  };
  const [requested] = members.map((m) => m.requested).filter(Boolean).sort();
  if (requested) merged.requested = requested;
  for (const id of ids) state.nodes.delete(id);
  state.nodes.set(as, merged);
  if (forest !== undefined) {
    // The trees of the merged nodes are one tree from now on.
    const trees = new Set(members.map((m) => m.tree));
    Object.assign(merged, { forest, tree: members[0].tree });
    for (const n of state.nodes.values()) if (n.forest === forest && trees.has(n.tree)) n.tree = merged.tree;
    retree(state.plan, state.nodes, [forest]);
  }
  for (const g of state.plan.gates) {
    if (g.nodes.some((x) => set.has(x))) g.nodes = uniqSorted(g.nodes.map((x) => (set.has(x) ? as : x)));
    if (g.dependsOnNodes?.some((x) => set.has(x))) g.dependsOnNodes = uniqSorted(g.dependsOnNodes.map((x) => (set.has(x) ? as : x)));
  }
  for (const n of state.nodes.values()) {
    if (n.id !== as && n.depends.some((d) => set.has(d))) n.depends = uniqSorted(n.depends.map((d) => (set.has(d) ? as : d)));
  }
  const cycle = cycleOf(state);
  if (cycle) return err(`the merge would leave a cycle: ${cycle.check ? cycle.message : cycle.path.join(' -> ')}`);
  dropDelivery(state, ids);
  const from = ids.filter((i) => i !== as);
  logRevision(state, now, 'merge', `merged ${from.join(', ')} into ${as}`, { into: as, from });
  return ok({ text: `merged ${from.join(', ')} into ${as} (${merged.acceptance.length} acceptance items kept)`, data: { into: as, from, node: merged } });
}

/**
 * Split a pending node. parts: [{ id, title, items: [1-based acceptance numbers] }]. The listed items move to the new
 * node (keeping their origin); the rest stay. The new nodes take the original's dependencies, and every dependent of
 * the original now depends on the original and on each new node.
 */
export function splitNode(state, id, parts, now) {
  const n = state.nodes.get(id);
  if (!n) return err(`no node ${id}`);
  if (n.status !== 'pending') return err(`cannot split ${id}: its status is ${n.status} (only pending nodes split)`);
  if (!parts.length) return err('split needs at least one --part <NEWID>=<item numbers>');
  const used = new Set();
  const made = [];
  for (const p of parts) {
    if (!ID_RE.test(p.id)) return err(`invalid new ID ${p.id}`);
    const taken = idTaken(state, p.id) || (made.some((m) => m.id === p.id || slug(m.id) === slug(p.id)) ? `${p.id} is named twice` : '');
    if (taken) return err(taken);
    if (!p.items.length) return err(`part ${p.id} needs at least one acceptance item`);
    for (const i of p.items) {
      if (!Number.isInteger(i) || i < 1 || i > n.acceptance.length) return err(`${id} has no acceptance item ${i} (1 to ${n.acceptance.length})`);
      if (used.has(i)) return err(`acceptance item ${i} is assigned twice`);
      used.add(i);
    }
    made.push(newNode({
      ...structuredClone(n), id: p.id, title: p.title || `${n.title} (${p.id})`, aliases: [], issues: [], prs: [], status: 'pending', blockedReason: '',
      acceptance: p.items.map((i) => ({ ...n.acceptance[i - 1], origin: n.acceptance[i - 1].origin || id })), notes: `Split from ${id}.`,
    }));
  }
  if (used.size === n.acceptance.length) return err(`${id} must keep at least one acceptance item; assign fewer items`);
  n.acceptance = n.acceptance.filter((_, i) => !used.has(i + 1)).map((a) => ({ ...a, origin: a.origin || id }));
  for (const m of made) state.nodes.set(m.id, n.forest === undefined ? m : Object.assign(m, { forest: n.forest, tree: n.tree }));
  const newIds = made.map((m) => m.id);
  for (const o of state.nodes.values()) {
    if (o.id !== id && !newIds.includes(o.id) && o.depends.includes(id)) o.depends = uniqSorted([...o.depends, ...newIds]);
  }
  for (const g of state.plan.gates) {
    if (g.nodes.includes(id)) g.nodes = uniqSorted([...g.nodes, ...newIds]);
    if (g.dependsOnNodes?.includes(id)) g.dependsOnNodes = uniqSorted([...g.dependsOnNodes, ...newIds]);
  }
  logRevision(state, now, 'split', `split ${newIds.join(', ')} out of ${id}`, { from: id, into: newIds });
  if (n.forest !== undefined) retree(state.plan, state.nodes, [n.forest]);
  return ok({ text: `split ${newIds.join(', ')} out of ${id}`, data: { from: id, parts: newIds } });
}

/** Move a node to a GitHub issue: remove it, drop dependents' edges to it with a note, keep its acceptance in the move record. */
export function moveToIssue(state, id, ref, now) {
  const n = state.nodes.get(id);
  if (!n) return err(`no node ${id}`);
  if (!REF_RE.test(ref ?? '')) return err(`${ref ?? '(none)'} is not an issue reference (owner/repo#N)`);
  if (!['pending', 'blocked', 'owner-deferred'].includes(n.status)) return err(`cannot move ${id}: its status is ${n.status} (only pending, blocked or owner-deferred nodes move)`);
  const gate = state.plan.gates.find((g) => g.dependsOnNodes?.includes(id));
  if (gate) return err(`cannot move ${id}: gate ${gate.id} requires it`);
  for (const [consumer, edges] of buildSchedule(state.plan, state.nodes).edges) {
    const required = edges.find(({ to, check }) => to === id && check !== undefined);
    if (required && consumer !== id) return err(`cannot move ${id}: ${consumer} check ${required.check} requires ${required.reference}; update that requirement first`);
  }
  state.nodes.delete(id);
  dropDelivery(state, [id]);
  for (const g of state.plan.gates) g.nodes = g.nodes.filter((x) => x !== id);
  const dependents = [];
  for (const o of state.nodes.values()) {
    if (!o.depends.includes(id)) continue;
    o.depends = o.depends.filter((d) => d !== id);
    o.notes = `${o.notes ? `${o.notes}\n` : ''}Dependency ${id} moved to issue ${ref}.`;
    dependents.push(o.id);
  }
  state.plan.moves.push({ id, title: n.title, ref, group: n.group, kind: n.kind, aliases: n.aliases, acceptance: n.acceptance, date: day(now) });
  logRevision(state, now, 'move-to-issue', `moved ${id} to ${ref}`, { from: id, into: ref });
  return ok({ text: `moved ${id} to ${ref}${dependents.length ? `; dependents re-pointed to a note: ${dependents.join(', ')}` : ''}`, data: { id, ref, dependents: dependents.sort(idCompare) } });
}

/** Add, open or close a gate: a named hold on groups or nodes that keeps them out of the ready set. */
export function editGate(state, action, id, f, now, scheduleFor = ({ plan, nodes }) => buildSchedule(plan, nodes)) {
  if (!ID_RE.test(id ?? '')) return err('give a gate ID');
  const g = state.plan.gates.find((x) => x.id === id);
  if (action === 'add') {
    if (g) return err(`gate ${id} already exists`);
    for (const n of f.nodes ?? []) if (!state.nodes.has(n)) return err(`unknown node ${n}`);
    for (const x of f.groups ?? []) if (!state.plan.groups.some((y) => y.id === x)) return err(`unknown group ${x}`);
    state.plan.gates.push({ id, title: f.title || id, open: true, groups: uniqSorted(f.groups ?? []), nodes: uniqSorted(f.nodes ?? []) });
  } else {
    if (!g) return err(`no gate ${id}`);
    if (action === 'close') {
      const schedule = scheduleFor(state);
      const problem = schedule.blocked.get(gateKey(id));
      if (problem) return err(`cannot close ${gateKey(id)}: ${problem.message}`);
      const unfinished = schedule.dependencies.get(gateKey(id)).filter((key) => !key.startsWith('gate ') && state.nodes.get(key)?.status !== 'done');
      const open = (g.dependsOnGates ?? []).filter((gateId) => state.plan.gates.find((other) => other.id === gateId)?.open !== false);
      const unmet = [...unfinished, ...open.map((gateId) => `gate ${gateId}`)];
      if (unmet.length) return err(`gate ${id} still needs ${unmet.join(', ')}`);
    }
    g.open = action === 'open';
  }
  logRevision(state, now, `gate-${action}`, `gate ${id} ${action === 'add' ? 'added' : action === 'open' ? 'opened' : 'closed'}`);
  return ok({ text: `gate ${id}: ${action}`, data: { id, action } });
}

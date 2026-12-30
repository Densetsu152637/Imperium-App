// The `forest` command: show, list, off, group and the edits.
import { buildOrder, dependencyEdges, filesOf, forestConfig, forestOff, hasForests, inputsOf, linksOf, membersOf } from './forest.mjs';
import { readPolicy } from './policy.mjs';
import { groupForests } from './forest-group.mjs';
import { FOREST_EDITS } from './forest-ops.mjs';
import { inspectPrimaryBatch } from './primary-checkpoint.mjs';
import { sameEntries } from './primary-git.mjs';
import { logRevision } from './ops.mjs';
import { err, idCompare, ok, usageErr } from './result.mjs';
import { editingSchedule } from './schedule-edit.mjs';
import { reading } from './snapshot.mjs';
import { cloneState, withLock } from './store.mjs';

const one = (f, k) => f[k]?.[f[k].length - 1];
export const FOREST_USAGE = 'usage: forest show <F>|list|add <F> <NODE>...|set <F> <field> <value>|pin <F> --reason r|unpin <F>|rm <F>|move <NODE>... --to <F>|join <F> <tree> <tree>|split <F> --tree <t> --as <F2>|promote <NEW> --from <NODE,...> --path p --title t --part <NODE>=<n,...> [--keep <NODE,...>]|off --out <dir>|group [--max n] [--pairs n] [--rebuild] [--apply --if-revision r]';

const csv = (values = []) => values.flatMap((v) => v.split(',')).map((x) => x.trim()).filter(Boolean);

export function forestStatus(list) {
  const open = list.filter((n) => n.status !== 'done');
  if (!open.length) return 'done';
  if (open.every((n) => n.status === 'in review')) return 'in review';
  if (open.some((n) => n.status === 'in progress')) return 'in progress';
  return open.some((n) => n.status === 'blocked') ? 'blocked' : 'pending';
}

function describe(state, config, forest) {
  const { plan, nodes } = state;
  const edges = dependencyEdges(plan, nodes);
  const list = buildOrder(membersOf(plan, nodes).get(forest.id), edges);
  const files = filesOf(plan, config.appendOnly);
  const waits = inputsOf(plan, nodes, list, edges);
  const links = linksOf(plan, nodes, edges);
  return {
    ...forest,
    status: forestStatus(list),
    nodes: list.map((n) => ({ id: n.id, tree: n.tree, title: n.title, status: n.status, size: n.size, security: n.security, acceptance: n.acceptance.map((a) => a.text), files: files(n) })),
    parents: [...links.get(forest.id)].map(([id, trees]) => ({ forest: id, trees: [...trees].sort(idCompare) })),
    children: [...links].filter(([, parents]) => parents.has(forest.id)).map(([id]) => id),
    inputs: [...new Set([...waits.values()].flat())].sort(idCompare),
    files: [...new Set(list.flatMap(files))].sort(),
  };
}

const describeText = (d) => [
  `${d.id}: ${d.title}`,
  `${d.status}, repo ${d.repo || 'none'}${d.pinned ? `, pinned: ${d.reason ?? ''}` : ''}${d.branch ? `, branch ${d.branch}` : ''}${d.pr ? `, pr ${d.pr}` : ''}`,
  ...d.nodes.map((n, i) => `  ${i + 1}. ${n.id} [tree ${n.tree}] ${n.status}: ${n.title}`),
  ...d.parents.map((p) => `after forest ${p.forest}, tree ${p.trees.join(', ')}`),
  d.inputs.length ? `waits for: ${d.inputs.join(', ')}` : '',
  d.files.length ? `files: ${d.files.join(', ')}` : '',
].filter(Boolean).join('\n');

function view(ctx, action, id) {
  return reading(ctx, (state) => {
    if (!hasForests(state.plan)) return err('the plan has no forests');
    const policy = readPolicy(ctx.dir, state.plan);
    if (!policy.ok) return policy;
    const config = forestConfig(policy.value);
    if (action === 'show') {
      const forest = state.plan.forests.find((x) => x.id === id);
      if (!forest) return err(`no forest ${id}`);
      const data = describe(state, config, forest);
      return ok({ text: describeText(data), data });
    }
    const members = membersOf(state.plan, state.nodes);
    const data = [...state.plan.forests].sort((a, b) => idCompare(a.id, b.id))
      .map((x) => ({ id: x.id, title: x.title, status: forestStatus(members.get(x.id)), nodes: members.get(x.id).map((n) => n.id) }));
    return ok({ text: data.map((x) => `${x.id}  ${x.status}  ${x.nodes.join(', ')}`).join('\n'), data });
  });
}

const groupText = (d) => [
  `${d.pairs} pair(s), longest chain ${d.chain}, finish ${d.finish} (one forest per node: ${d.ungrouped}), ${d.conflicts} file conflict(s) between unordered forests`,
  ...d.dissolved.map((id) => `dissolved forest ${id}, which was on a cycle`),
  ...d.placed.map((p) => `forest ${p.forest}: add ${p.nodes.join(', ')}`),
  ...d.joins,
  d.extraWaits.length ? `wait for extra work: ${d.extraWaits.join(', ')}` : '',
  ...d.leftOut.map((x) => `left out ${x.id}: ${x.why}`),
  ...d.promote.map((x) => `consider forest promote for ${x.path}, changed by ${x.nodes.join(', ')}`),
].filter(Boolean).join('\n');

/** A group apply writes many files; on a primary checkout an interrupted write is restored from the last commit by hand. */
function committed(ctx) {
  if (ctx.live?.mode !== 'primary') return ok(null);
  if (!ctx.primaryCommit?.ok) return ctx.primaryCommit ?? err('the primary roadmap cannot be written outside its writer lock');
  const batch = inspectPrimaryBatch(ctx.primaryCommit.value);
  if (!batch.ok) return batch;
  return sameEntries(batch.value.base, batch.value.expected) ? ok(null)
    : err('the plan has uncommitted changes; commit them first, then run forest group --apply again (an interrupted write must be restored by hand)');
}

function group(ctx, f) {
  const number = (name) => (f[name] ? Number(one(f, name)) : undefined);
  const [max, pairs] = [number('max'), number('pairs')];
  if (f.keep) return usageErr('--keep goes with forest promote');
  if ([max, pairs].some((x) => x !== undefined && !(Number.isInteger(x) && x > 0))) return usageErr('--max and --pairs take a whole number above 0');
  if (f.apply && ctx.expected === undefined) return usageErr('forest group --apply needs --if-revision <revision>; get it with: revision');
  const propose = (state) => {
    const policy = readPolicy(ctx.dir, state.plan);
    if (!policy.ok) return policy;
    const config = forestConfig(policy.value);
    if (max > config.hardMax) return err(`--max ${max} is above the hard limit of ${config.hardMax}`);
    const made = groupForests(state, { ...config, maxNodes: max ?? config.maxNodes, pairs: pairs ?? config.pairs }, { rebuild: f.rebuild === true });
    return made.ok ? ok({ text: groupText(made.value), data: made.value }) : made;
  };
  if (!f.apply) return reading(ctx, (state) => propose(cloneState(state)));
  return editingSchedule(ctx, (state) => {
    const clean = committed(ctx);
    if (!clean.ok) return clean;
    const made = propose(state);
    if (made.ok && (made.value.data.placed.length || made.value.data.dissolved.length)) {
      logRevision(state, ctx.now, 'forest-group', `grouped ${made.value.data.placed.reduce((s, p) => s + p.nodes.length, 0)} node(s) into forests`);
    }
    return made;
  });
}

export function forestCommand(ctx, pos, f) {
  const [, action, id] = pos;
  if (action === 'show' || action === 'list') {
    if (action === 'show' && !id) return usageErr(FOREST_USAGE);
    return view(ctx, action, id);
  }
  if (action === 'group') return group(ctx, f);
  if (f.apply || f.rebuild || f.max || f.pairs) return usageErr('--apply, --rebuild, --max and --pairs go with forest group');
  if (f.keep && action !== 'promote') return usageErr('--keep goes with forest promote');
  if (action === 'off') {
    const out = one(f, 'out');
    if (!out) return usageErr('forest off needs --out <new folder>');
    return withLock(ctx.dir, () => {
      const made = forestOff(ctx.dir, out);
      return made.ok ? ok({ text: `wrote ${made.value.nodes} node(s) without forests, at schema ${made.value.schema}, to ${made.value.out}`, data: made.value }) : made;
    }, ctx);
  }
  if (!Object.hasOwn(FOREST_EDITS, action ?? '')) return usageErr(FOREST_USAGE);
  if (ctx.expected === undefined) return usageErr(`forest ${action} needs --if-revision <revision>; get it with: revision`);
  if (f.as?.length && action !== 'split') return usageErr(`forest ${action} takes no --as ${one(f, 'as')}`);
  const flags = { title: one(f, 'title'), reason: one(f, 'reason'), to: one(f, 'to'), as: one(f, 'as'), path: one(f, 'path'), trees: csv(f.tree), from: csv(f.from), keep: csv(f.keep), parts: f.part ?? [] };
  return editingSchedule(ctx, (state) => FOREST_EDITS[action](state, ctx, pos.slice(2), flags));
}

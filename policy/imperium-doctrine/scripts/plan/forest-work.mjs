// `ready --forests`: the forests that can start now, best first, within the limit of running forests per file.
import { obstacle, openMembers } from './claim-commands.mjs';
import { filesOf, forestConfig, hasForests, linksOf } from './forest.mjs';
import { forestStatus } from './forest-cli.mjs';
import { pathsOverlap } from './graph.mjs';
import { canonicalRepo } from './repos.mjs';
import { err, idCompare, ok } from './result.mjs';
import { deliveryOf, isUnmet } from './usable.mjs';
import { known } from './sync.mjs';

/** For each forest with work left: the length of the longest chain of unfinished forests that waits behind it. */
function chains(children, isOpen) {
  const memo = new Map();
  const depth = (id) => {
    if (!memo.has(id)) {
      memo.set(id, 0);
      memo.set(id, (children.get(id) ?? []).filter(isOpen).reduce((most, child) => Math.max(most, 1 + depth(child)), 0));
    }
    return memo.get(id);
  };
  return depth;
}

export function readyForests(ctx, state, running, { repos = [] } = {}) {
  const { plan, nodes } = state;
  if (!hasForests(plan)) return err('the plan has no forests');
  const stranger = running.find((id) => !plan.forests.some((f) => f.id === id));
  if (stranger) return err(`no forest ${stranger}`);
  const context = known(ctx, state);
  if (!context.ok) return context;
  const config = forestConfig(context.value.policy);
  const files = filesOf(plan, config.appendOnly);
  const links = linksOf(plan, nodes);
  const open = new Map(plan.forests.map((f) => [f.id, openMembers(state, f.id)]).filter(([, r]) => r.ok).map(([id, r]) => [id, r.value]));
  const filesIn = new Map([...open].map(([id, { list }]) => [id, [...new Set(list.flatMap(files))].sort()]));
  const children = new Map([...open.keys()].map((id) => [id, [...links].filter(([, parents]) => parents.has(id)).map(([child]) => child)]));
  const depth = chains(children, (id) => open.has(id));
  const claimed = new Set([...context.value.claims.keys()].map((id) => nodes.get(id)?.forest).filter(Boolean));
  /** The pull requests of a node that are not closed, recorded or matched. One that was never read counts as open. */
  const pullsOf = (node) => {
    const match = context.value.matches.byNode.get(node.id);
    const stateOf = new Map([...match.recorded, ...match.matched].map((x) => [x.ref, x.pull.state]));
    const foreign = new Set(match.foreign.map((x) => x.ref));
    return [...new Set([...node.prs, ...match.matched.map((x) => x.ref)])].filter((ref) => !foreign.has(ref)).map((ref) => stateOf.get(ref) ?? 'OPEN').filter((s) => s !== 'CLOSED');
  };
  // A claim is not the only sign of work: after the hand-in, the status and the pull request still hold the files.
  const atWork = [...open].filter(([, { list }]) => ['in progress', 'in review'].includes(forestStatus(list)) || list.some((n) => pullsOf(n).includes('OPEN'))).map(([id]) => id);
  const busy = [...new Set([...running, ...claimed, ...atWork])].filter((id) => open.has(id));
  const wanted = repos.map((r) => canonicalRepo(plan, r));

  const startableNow = [...open].filter(([id, { forest, list }]) => {
    // A pending node that was judged and found short still has work to do, whatever its merged pull request says.
    const isShort = (n) => n.status === 'pending' && (n.acceptance.some(isUnmet) || deliveryOf(plan, n.id).titleUncovered);
    if (busy.includes(id) || list.every((n) => pullsOf(n).length && !isShort(n))) return false;
    if (wanted.length && !wanted.includes(canonicalRepo(plan, forest.repo))) return false;
    const together = new Set(list.map((n) => n.id));
    return list.every((n) => !obstacle(ctx, state, n, context.value, together));
  }).map(([id]) => id).sort((a, b) => depth(b) - depth(a) || idCompare(a, b));

  const writing = busy.map((id) => filesIn.get(id));
  const rows = [];
  for (const id of startableNow) {
    const own = filesIn.get(id);
    if (own.some((file) => writing.filter((other) => pathsOverlap([file], other)).length >= config.shareLimit)) continue;
    writing.push(own);
    const { forest, list } = open.get(id);
    rows.push({
      id,
      title: forest.title,
      nodes: list.map((n) => n.id),
      files: own,
      parents: [...links.get(id).keys()].sort(idCompare),
      sharing: busy.filter((other) => pathsOverlap(own, filesIn.get(other))).length,
      chain: depth(id),
      unblocks: children.get(id).filter((child) => open.has(child)).sort((a, b) => depth(b) - depth(a) || idCompare(a, b)),
    });
  }
  const line = (r) => [
    `${r.id}: ${r.title}`,
    `  nodes in order: ${r.nodes.join(', ')}`,
    `  files: ${r.files.join(', ') || 'none'}`,
    `  after: ${r.parents.join(', ') || 'none'}; running forests sharing a file: ${r.sharing}`,
    `  unblocks: ${r.unblocks.join(', ') || 'none'} (longest chain ${r.chain})`,
  ].join('\n');
  return ok({ text: rows.length ? rows.map(line).join('\n') : 'no forest is ready', data: rows });
}

// Audit the exact worktree revisions kept by an explicit primary repair.
import { appendHistory, readHistory } from './history.mjs';
import { labelOf } from './plan-git.mjs';
import { localGit } from './primary-git.mjs';
import { ok } from './result.mjs';
import { nodeRevision } from './revision.mjs';
import { slug } from './store.mjs';

function lastAudit(dir) {
  const { lines } = readHistory(dir).value;
  const nodes = new Map(lines.flatMap((line) => line.nodes.filter((node) => !node.fields.includes('announcedPr'))
    .map((node) => ['nodes/' + slug(node.id) + '.json', node])));
  return { lines, nodes, plan: lines.findLast((line) => line.plan) };
}

function recoveredNode(site, name, bytes, prior) {
  const relative = name.slice(site.qualify('').length);
  const known = prior.get(relative);
  const original = !bytes && !known ? localGit(site.top, ['show', site.parent + ':' + name]).value : undefined;
  const id = known?.id ?? labelOf(relative, bytes, original ? Buffer.from(original) : undefined);
  return { id, fields: ['recovered'], before: known?.after ?? null, after: bytes ? nodeRevision(bytes) : null };
}

/**
 * An `adopted` file is recorded when its last known revision differs, or when it has none. For the other states see primaryFileStates.
 * `seen.replaced` names kept files that are older than their version on main; each gets an entry, so the node's history shows it.
 * A failed or repeated repair leaves the same audit identity, so retries can finish the journal without duplicate entries.
 */
export function recordPrimaryRepair(ctx, site, seen, disk, note) {
  const { lines, nodes: prior, plan: priorPlan } = lastAudit(site.dir);
  const planName = site.qualify('plan.json');
  const changed = seen.files.filter(({ name, state }) => {
    if (!['before', 'adopted'].includes(state)) return true;
    const previous = name === planName ? priorPlan?.planAfter : prior.get(name.slice(site.qualify('').length))?.after;
    const bytes = disk.get(name);
    return (state === 'adopted' || previous !== undefined) && previous !== (bytes ? nodeRevision(bytes) : null);
  });
  const last = lines.at(-1);
  const relative = (name) => name.slice(site.qualify('').length);
  const replaced = seen.replaced?.length ? { replaced: seen.replaced.map(relative) } : {};
  const isSameWarning = JSON.stringify(last?.replaced) === JSON.stringify(replaced.replaced);
  const isAdoption = seen.files.every(({ state }) => state === 'adopted');
  if (isAdoption && !changed.length && last?.command === 'repair' && last.note === note && isSameWarning) return ok(null);
  const entries = seen.files.filter((file) => changed.includes(file) || seen.replaced?.includes(file.name));
  const nodes = entries.filter(({ name }) => name !== planName)
    .map(({ name }) => recoveredNode(site, name, disk.get(name), prior));
  const plan = entries.some(({ name }) => name === planName) ? { plan: ['recovered'], planAfter: nodeRevision(disk.get(planName)) } : {};
  const identity = [site.parent, seen.journal?.scratch ?? null, seen.files.map(({ name }) => name),
    nodes.map(({ id, after }) => [id, after]), plan.planAfter ?? null, note, ...(replaced.replaced ?? [])];
  const repair = nodeRevision(JSON.stringify(identity));
  if (last?.repair === repair) return ok(null);
  return appendHistory(site.dir, { v: 1, at: ctx.now.toISOString(), ...ctx.who, command: 'repair', repair, note, nodes, ...plan, ...replaced });
}

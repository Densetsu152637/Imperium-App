// plan check: schema, unknown dependencies, cycles, duplicate IDs, alias completeness and size sanity.
// Findings are { level: 'error' | 'warning', code, id?, message }; errors make the command exit 1.
import { howToDeclare, looksExternal, splitRef } from './external-ref.mjs';
import { forestFindings, hasForests } from './forest.mjs';
import { buildSchedule } from './schedule.mjs';
import { unknownRepos } from './repos.mjs';
import { idCompare } from './result.mjs';
import { ID_RE } from './schema.mjs';

/** How many acceptance items a minor set may carry before it reads as a larger node. */
export const MINOR_SET_MAX_ITEMS = 6;

/** Check what readPlanDir returned: { plan, nodes: [node], problems }. */
export function checkPlan({ plan, nodes, problems }, config) {
  const out = problems.filter(({ code }) => code !== 'malformed-requirement').map((p) => ({ level: 'error', code: p.code, message: p.message }));
  const add = (level, code, message, id) => out.push({ level, code, message, ...(id ? { id } : {}) });
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const groups = new Set((plan.groups ?? []).map((g) => g.id));
  const gates = plan.gates ?? [];
  const gateIds = new Set(gates.map((g) => g.id));
  const moves = plan.moves ?? [];
  const moved = new Map(moves.flatMap((m) => [m.id, ...(m.aliases ?? [])].map((x) => [x, m.ref])));
  const aliasOwner = new Map();

  for (const n of nodes) {
    if (!groups.has(n.group)) add('error', 'unknown-group', `${n.id}: group ${n.group} is not in plan.json`, n.id);
    for (const d of n.depends) {
      if (byId.has(d)) continue;
      const other = splitRef(plan, d);
      if (other) {
        if (!ID_RE.test(other.id)) add('error', 'external-reference', `${n.id} depends on ${d}, which names no node ID after the colon`, n.id);
        continue;
      }
      const owner = nodes.find((o) => o.aliases.includes(d));
      if (owner) add('error', 'unknown-dependency', `${n.id} depends on ${d}, an alias; depend on ${owner.id}`, n.id);
      else if (moved.has(d)) add('error', 'unknown-dependency', `${n.id} depends on ${d}, which moved to ${moved.get(d)}; remove the dependency`, n.id);
      else if (looksExternal(d, ID_RE)) add('error', 'unknown-dependency', `${n.id} depends on ${howToDeclare(d)}`, n.id);
      else add('error', 'unknown-dependency', `${n.id} depends on unknown node ${d}`, n.id);
    }
    for (const a of n.aliases) {
      if (a === n.id) add('error', 'alias', `${n.id} lists itself as an alias`, n.id);
      else if (byId.has(a)) add('error', 'alias', `${n.id} has alias ${a}, which is also a node ID`, n.id);
      else if (aliasOwner.has(a) && aliasOwner.get(a) !== n.id) add('error', 'alias', `alias ${a} is claimed by ${aliasOwner.get(a)} and ${n.id}`, n.id);
      aliasOwner.set(a, n.id);
    }
    if (n.kind === 'pr' && !n.size && n.status !== 'done') add('warning', 'size', `${n.id}: a pr node has no size (minor-set, few-medium or large)`, n.id);
    if (n.size === 'minor-set' && n.acceptance.length > MINOR_SET_MAX_ITEMS) add('warning', 'size', `${n.id}: a minor set with ${n.acceptance.length} acceptance items looks larger; check its size or split it`, n.id);
    if (n.size === 'large' && n.acceptance.length === 0 && n.status !== 'done') add('warning', 'size', `${n.id}: a large node has no acceptance items`, n.id);
    if (n.status === 'done' && n.acceptance.some((a) => !a.done)) add('warning', 'acceptance', `${n.id} is done with unchecked acceptance items`, n.id);
  }
  // Alias completeness: every ID a merge retired still resolves to a node (as an alias, an ID or a moved node).
  for (const r of plan.revisions ?? []) {
    if (r.op !== 'merge') continue;
    for (const from of r.from ?? []) {
      if (!byId.has(from) && !aliasOwner.has(from) && !moved.has(from)) add('error', 'alias', `merge ${r.rev} retired ${from}, but no node lists it as an alias`);
    }
  }
  for (const g of gates) {
    if (byId.has(g.id) || aliasOwner.has(g.id) || moved.has(g.id)) add('error', 'gate-id', `gate ${g.id} conflicts with a node, alias or moved issue`);
    for (const x of g.groups) if (!groups.has(x)) add('error', 'unknown-gate-target', `gate ${g.id} names unknown group ${x}`);
    for (const x of g.nodes) if (!byId.has(x)) add('error', 'unknown-gate-target', `gate ${g.id} names unknown node ${x}`);
    for (const x of g.dependsOnNodes ?? []) if (!byId.has(x)) add('error', 'unknown-gate-input', `gate ${g.id} depends on unknown node ${x}`);
    for (const x of g.dependsOnGates ?? []) if (!gateIds.has(x)) add('error', 'unknown-gate-input', `gate ${g.id} depends on unknown gate ${x}`);
    for (const x of g.rollupGroups ?? []) if (!groups.has(x)) add('error', 'unknown-gate-target', `gate ${g.id} names unknown rollup group ${x}`);
  }
  if (!problems.some(({ code }) => code === 'schema')) out.push(...buildSchedule(plan, byId).findings);
  for (const name of unknownRepos(plan, nodes)) {
    const ids = nodes.filter((n) => n.repos.includes(name)).map((n) => n.id).sort(idCompare);
    add('warning', 'unknown-repo', `repository ${name} is not in the alias map (used by ${ids.slice(0, 3).join(', ')}${ids.length > 3 ? ` and ${ids.length - 3} more` : ''})`);
  }
  if (hasForests(plan) && !out.some((x) => x.level === 'error' && x.code === 'schema')) out.push(...forestFindings(plan, byId, config));
  return out.sort((a, b) => (a.level === b.level ? idCompare(a.id ?? '', b.id ?? '') || (a.message < b.message ? -1 : a.message > b.message ? 1 : 0) : a.level === 'error' ? -1 : 1));
}

/** Readable form of the findings plus a summary line. */
export function formatFindings(findings, nodeCount) {
  const errors = findings.filter((f) => f.level === 'error').length;
  const warnings = findings.length - errors;
  const lines = findings.map((f) => `${f.level.padEnd(7)} ${f.code.padEnd(18)} ${f.message}`);
  lines.push(`${nodeCount} node(s), ${errors} error(s), ${warnings} warning(s)`);
  return lines.join('\n');
}

// One offline structural graph for validation, readiness, claims and gate closure.
import { splitRef } from './external-ref.mjs';
import { checkReferences, indexReferences } from './requirements.mjs';
import { idCompare } from './result.mjs';
import { ID_RE } from './schema.mjs';
import { dependentsOf, scheduleCycles } from './schedule-cycles.mjs';

/** Gate keys cannot collide with node IDs, which do not contain spaces. */
export const gateKey = (id) => `gate ${id}`;

/** Whether a gate names a node directly or by group, independent of its open state. */
export const gateCovers = (gate, node) => gate.nodes.includes(node.id) || gate.groups.includes(node.group);

const finding = (level, code, id, message, extra = {}) => ({ level, code, id, message, ...extra });
const label = (id, check) => `${id} check ${check}`;
const plainEdge = (to) => ({ to });

function referencesFor(index, id, items, base) {
  const refs = checkReferences(index, items, base.map(({ to }) => to), ID_RE);
  const findings = refs.flatMap(({ check, reference, legacy, failure, problem, path }) => {
    const details = { check, reference, path: [id, ...(path ?? [reference])] };
    if (legacy) return [finding('warning', 'acceptance-review', id, `${label(id, check)}: review the legacy reference ${reference}`, details)];
    if (problem) return [finding('error', 'acceptance-requirement', id, `${label(id, check)}: ${problem} (${details.path.join(' -> ')})`, { ...details, failure })];
    return [];
  });
  const edges = refs.flatMap(({ check, reference, producers = [] }) => producers.map((to) => ({ to, check, reference })));
  return { edges: [...base, ...edges], findings };
}

function cycleFinding({ from, check, reference, path }) {
  const external = path.some((id) => id.includes(':')) && path.some((id) => !id.includes(':'));
  const gate = path.some((id) => id.startsWith('gate '));
  const code = external ? 'external-cycle' : gate ? 'gate-cycle' : 'cycle';
  const kind = external ? 'dependency cycle through another plan' : gate ? 'gate dependency cycle' : 'dependency cycle';
  const description = `${kind}: ${path.join(' -> ')}`;
  if (check === undefined) return finding('error', code, from, description, { path });
  return finding('error', code, from, `${label(from, check)} requires ${reference}; ${description}`, { check, reference, path });
}

function propagate(blocked, incoming) {
  for (const [id, issue] of blocked) {
    for (const from of incoming.get(id) ?? []) if (!blocked.has(from)) blocked.set(from, issue);
  }
  return blocked;
}

function edgesFor(plan, nodes, index) {
  const gates = plan.gates ?? [];
  const nodeEdges = [...nodes].map(([id, node]) => {
    const direct = referencesFor(index, id, node.acceptance ?? [], (node.depends ?? []).map(plainEdge));
    const holds = gates.filter((gate) => gateCovers(gate, node)).map((gate) => plainEdge(gateKey(gate.id)));
    return { id, ...direct, holds };
  });
  const gateEdges = gates.map((gate) => {
    const inputs = [...(gate.dependsOnNodes ?? []), ...(gate.dependsOnGates ?? []).map(gateKey)];
    return { id: gateKey(gate.id), ...referencesFor(index, gateKey(gate.id), gate.acceptance ?? [], inputs.map(plainEdge)), holds: [] };
  });
  return [...nodeEdges, ...gateEdges].sort((a, b) => idCompare(a.id, b.id));
}

const edgeKey = (from, to) => JSON.stringify([from, to]);

/** True when the finding concerns a dependency or gate cycle. */
export const isCycleFinding = ({ code }) => ['cycle', 'gate-cycle', 'external-cycle'].includes(code);

/** Find a cycle with a newly cyclic edge. Unrelated edits can still repair a previously invalid plan. */
export function introducedCycle(before, after) {
  const added = [...after.cyclicEdges].find((edge) => !before.cyclicEdges.has(edge));
  if (!added) return null;
  const changed = after.findings.filter(isCycleFinding);
  return changed.find(({ path }) => path.slice(1).some((to, i) => !before.cyclicEdges.has(edgeKey(path[i], to)))) ?? changed[0];
}

/** Derive structural findings, dependency IDs and per-vertex blockers, independently of status and facts. */
export function buildSchedule(plan, nodes, { edges: remote = new Map(), canonical = (id) => id, blockers = new Map() } = {}) {
  const vertices = edgesFor(plan, nodes, indexReferences(plan, nodes));
  const edges = new Map([...remote, ...vertices.map((vertex) => [vertex.id,
    [...vertex.edges, ...vertex.holds].map((edge) => ({ ...edge, to: canonical(edge.to) })).sort((a, b) => idCompare(a.to, b.to)),
  ])]);
  const incoming = dependentsOf(edges);
  const findings = vertices.flatMap((vertex) => vertex.findings);
  const blocked = new Map(blockers);
  for (const vertex of vertices) {
    const problem = vertex.findings.find(({ level }) => level === 'error');
    const missing = vertex.edges.find(({ to }) => !edges.has(to) && !splitRef(plan, to));
    if (problem) blocked.set(vertex.id, problem);
    else if (missing) blocked.set(vertex.id, finding('error', 'unknown-dependency', vertex.id, `${vertex.id} depends on unknown ${missing.to}`, { path: [vertex.id, missing.to] }));
  }
  const cyclicEdges = new Set();
  for (const { members, cycles, internal } of scheduleCycles(edges, incoming)) {
    const issues = cycles.map(cycleFinding).filter((issue) => issue.code === 'external-cycle' || issue.path.every((id) => !id.includes(':')));
    if (!issues.length) continue;
    for (const { from, to } of internal) cyclicEdges.add(edgeKey(from, to));
    findings.push(...issues);
    for (const id of members) if (!blocked.has(id)) blocked.set(id, issues.find((issue) => issue.id === id) ?? issues[0]);
  }
  const dependencies = new Map(vertices.map(({ id, edges: direct }) => [id, [...new Set(direct.map(({ to }) => to))].sort(idCompare)]));
  return { dependencies, edges, cyclicEdges, findings, blocked: propagate(blocked, incoming) };
}

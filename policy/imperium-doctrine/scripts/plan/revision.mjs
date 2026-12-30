// Fingerprints that tell a caller whether what it read is still true. Pure; computed from the data, never stored.
import { createHash } from 'node:crypto';
import { REQUIREMENTS_SCHEMA_VERSION, requirementsOn } from './requirements.mjs';
import { idCompare, ok, usageErr } from './result.mjs';

const short = (data) => createHash('sha256').update(data).digest('hex').slice(0, 16);

/** The revision of one node: over the exact bytes of its file, so any change of the file changes it. */
export const nodeRevision = (bytes) => short(bytes);
export const REVISION_RE = /^[0-9a-f]{16}$/;

/** JSON with every object's keys in one order, so the same data gives the same text. */
const canonical = (v) => {
  if (Array.isArray(v)) return `[${v.map(canonical).join(',')}]`;
  if (v && typeof v === 'object') return `{${Object.keys(v).sort().filter((k) => v[k] !== undefined).map((k) => `${JSON.stringify(k)}:${canonical(v[k])}`).join(',')}}`;
  return JSON.stringify(v);
};
/** Fingerprint the requirement a worker checked, independently of status or evidence. */
export const checkCriterionRevision = ({ text, origin, requires }) => short(canonical({ text, origin, requires }));

const DECIDING = ['done', 'blocked', 'owner-deferred'];

/**
 * The revision of what decides which work may start: IDs, aliases, kinds, groups, dependencies, security marks, gates,
 * moves, confirmations, and whether a node is done, blocked, deferred or open. Notes, ticks, links and the moves between
 * pending, in progress and in review leave it as it is.
 */
export function graphRevision({ plan, nodes }) {
  const sorted = (list) => [...list].sort(idCompare);
  const graph = Object.fromEntries([...nodes.values()].map((n) => [n.id, {
    aliases: sorted(n.aliases), kind: n.kind, group: n.group, depends: sorted(n.depends), security: n.security,
    status: DECIDING.includes(n.status) ? n.status : 'open',
    ...(n.forest === undefined ? {} : { forest: n.forest }),
    ...(n.acceptance?.some((item) => Object.hasOwn(item, 'requires'))
      ? { requirements: n.acceptance.map((item) => Object.hasOwn(item, 'requires') ? { value: item.requires } : null) } : {}),
  }]));
  const splits = (plan.revisions ?? []).filter(({ op }) => op === 'split').map(({ from, into }) => ({ from, into }));
  return short(canonical({
    nodes: graph, gates: plan.gates, moves: plan.moves, delivery: plan.delivery ?? {},
    ...(plan.artifacts !== undefined ? { artifacts: plan.artifacts } : {}),
    ...(requirementsOn(plan) ? { schema: REQUIREMENTS_SCHEMA_VERSION, splits } : {}),
  }));
}

/**
 * Read --if-node and --if-graph: { nodes: Map<id, rev>, graph }. `target` is the command's one node, which a bare revision
 * means; it is undefined for commands without one.
 */
export function parseGuards({ node = [], graph = [] }, target) {
  const nodes = new Map();
  for (const text of node.flatMap((v) => v.split(','))) {
    const at = text.lastIndexOf('=');
    const [id, revision] = at < 0 ? [target, text.trim()] : [text.slice(0, at).trim(), text.slice(at + 1).trim()];
    if (!id) return usageErr('--if-node must name the node here, as <ID>=<revision>');
    if (!REVISION_RE.test(revision)) return usageErr('--if-node needs the 16-digit nodeRevision that show prints');
    if (nodes.has(id) && nodes.get(id) !== revision) return usageErr(`--if-node names ${id} twice`);
    nodes.set(id, revision);
  }
  if (graph.length > 1 || (graph.length === 1 && !REVISION_RE.test(graph[0]))) return usageErr('--if-graph needs exactly one graph revision from the revision command');
  return ok({ nodes, graph: graph[0] });
}

/** Refuse an edit that speaks of a node's items by number, or replaces its notes, without the revision it was read at. */
export function needsNode(guards, id, what) {
  if (guards.nodes.has(id)) return ok(null);
  return usageErr(`${what} needs --if-node <revision>, because ${id} may have changed since you read it; get the revision with: show ${id} --json (to add text to the notes, use --note)`);
}

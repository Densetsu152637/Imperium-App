// The `nodes` argument of swarm-roadmap from a plan folder of schema 1 to 3, read as it is stored. Which field gives what:
//   security      the node field `security`; a node where it is neither true nor false is listed in `unflagged`
//   foundation    a line `foundation: true`, or the tag `[foundation]`, in the node's `notes` (the plan has no field for it)
//   hooks         files outside the node's paths where it may add single hook lines: a line `hooks: a, b` in its notes, or
//                 the sentence "This node may add additive hook lines only (...) in: a, b;"
//   blocked       status `blocked` or `owner-deferred`, an open gate, or a kind other than `pr`: a decision comes first
//   deferred      status `owner-deferred`
//   demands       the plan tool's fingerprint of every node, by id
//   records       the plan's own review records (`reviews`, plan tool 0.6.0 or later), each for the content it speaks of
// Notes give nothing else: the builder gets them as data, and they are no part of what a review covers.
import { createHash } from 'node:crypto';
import { existsSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { uniqSorted } from '../plan/result.mjs';
import { gateCovers } from '../plan/schedule.mjs';
import { readJson } from './state.mjs';

const STATUS = { done: 'done', pending: 'pending', 'in progress': 'in-progress', 'in review': 'in-progress' };

const spaced = (text) => String(text).replace(/\s+/g, ' ').trim();
const canonical = (v) => (Array.isArray(v) ? `[${v.map(canonical).join(',')}]`
  : v && typeof v === 'object' ? `{${Object.keys(v).sort().filter((key) => v[key] !== undefined).map((key) => `${JSON.stringify(key)}:${canonical(v[key])}`).join(',')}}` : JSON.stringify(v));
const short = (data) => createHash('sha256').update(data).digest('hex').slice(0, 16);
/** The plan tool's fingerprint of a node's demand. Use its own `demandOf` once the pinned copy in scripts/plan has it. */
export const demandOf = ({ title, kind, security, forest, repos, paths, depends, acceptance }) => short(canonical({
  title: spaced(title), kind, security, forest, repos: uniqSorted(repos || []), paths: uniqSorted(paths || []), depends: uniqSorted(depends || []),
  acceptance: (acceptance || []).filter((item) => item.found === undefined).map(({ text, requires }) => ({ text: spaced(text), requires: Array.isArray(requires) ? uniqSorted(requires.map(canonical)) : requires })),
}));

/** The files the notes open to the node for hook lines; a sentence about later nodes gives this one nothing. */
export const hooksOf = (notes = '') => [...notes.matchAll(/^\s*hooks:\s*(.+)$/gim), ...notes.matchAll(/this node may add additive hook lines only[^:\n]*\bin:\s*([^;\n]+)/gi)]
  .flatMap(([, list]) => list.split(',')).map((path) => path.trim().replace(/[.`]+$|^`/g, '')).filter((path) => /^[\w.-]+(\/[\w.-]+)*$/.test(path) && !path.split('/').some((part) => /^\.+$/.test(part)));

const VERDICT = { pass: 'pass', adopted: 'pass', waived: 'waived', findings: 'findings' };
/** What the plan's own record says of a node; nothing while a reading is still to come. */
function recorded(node, record, content) {
  if (!record || !VERDICT[record.verdict] || (record.needs?.length && record.verdict !== 'findings')) return [];
  return [{ id: node.id, revision: record.demand === demandOf(node) ? content : `older: ${record.demand}`, verdict: VERDICT[record.verdict], by: record.by,
    ...(record.findings?.length ? { findings: record.findings } : {}), ...(record.verdict === 'waived' ? { words: record.note || '', reason: `recorded in the plan by ${record.by}` } : {}) }];
}

export function planNodes(folder, contentOf) {
  const plan = readJson(join(folder, 'plan.json'));
  if (!plan || !existsSync(join(folder, 'nodes'))) throw new Error(`${folder} is not a plan folder`);
  const stored = new Map();
  const nodes = readdirSync(join(folder, 'nodes')).filter((file) => file.endsWith('.json')).sort().map((file) => {
    const node = readJson(join(folder, 'nodes', file));
    if (!node?.id) throw new Error(`nodes/${file} is damaged`);
    stored.set(node.id, node);
    const gate = plan.gates?.find((entry) => entry.open && gateCovers(entry, node));
    const why = ['blocked', 'owner-deferred'].includes(node.status) ? node.blockedReason || node.status
      : gate ? `gate ${gate.id}: ${gate.title}` : node.kind !== 'pr' ? `a node of kind ${node.kind}` : '';
    const isDone = node.status === 'done';
    return {
      id: node.id, title: node.title, repo: node.repos?.[0] || '', status: isDone ? 'done' : STATUS[node.status] || 'pending',
      deps: node.depends || [], paths: node.paths || [], gated: !isDone && Boolean(why), gate: isDone ? '' : why,
      acceptance: (node.acceptance || []).map((item) => item.text),
      brief: node.title, ...(node.notes?.trim() ? { notes: node.notes.trim() } : {}),
      ...(node.status === 'owner-deferred' ? { deferred: true } : {}),
      ...(node.forest ? { forest: node.forest } : {}),
      ...(typeof node.security === 'boolean' ? { security: node.security } : {}),
      foundation: /^\s*foundation:\s*true\s*$|\[foundation\]/im.test(node.notes || ''),
      ...(hooksOf(node.notes).length ? { hooks: uniqSorted(hooksOf(node.notes)) } : {}),
    };
  });
  const own = plan.reviews || readJson(join(folder, 'policy.json'))?.review;
  const records = own && contentOf ? nodes.filter((n) => n.status !== 'done').flatMap((n) => recorded(stored.get(n.id), plan.reviews?.[n.id], contentOf(n))) : null;
  return { nodes, records, demands: new Map([...stored].map(([id, node]) => [id, demandOf(node)])), unflagged: nodes.filter((node) => node.status !== 'done' && node.security === undefined).map((node) => node.id) };
}

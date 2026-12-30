// What root confirms about finished work, stored in the plan: the exact set of pull requests, cleared reverts, and which
// checks the merged work met. Each function changes a cloned state in place and returns a Result, like ops.mjs.
import { logRevision } from './ops.mjs';
import { parseRef } from './repos.mjs';
import { err, ok } from './result.mjs';
import { needsNode } from './revision.mjs';
import { isPendingCheckoff, isStaleCheckoff, otherObservation, REF_RE, settleCheckoff } from './schema.mjs';
import { deliveryOf, livePulls, openReverts, recordedPulls, setProblem, usable } from './usable.mjs';

const today = (now) => now.toISOString().slice(0, 10);
const store = (state, id, entry) => { state.plan.delivery = { ...state.plan.delivery, [id]: entry }; };

function confirmSet(state, node, prs, facts) {
  const wrong = prs.find((r) => !REF_RE.test(r));
  if (wrong !== undefined) return err(`${wrong} is not a pull request reference (owner/repo#N)`);
  const key = (r) => parseRef(state.plan, r).key;
  const given = new Set(prs.map(key));
  const stranger = prs.find((r) => !node.prs.some((x) => key(x) === key(r)));
  if (stranger) return err(`${stranger} is not recorded on ${node.id}; record it first: set ${node.id} --pr ${stranger}`);
  const closed = recordedPulls(state.plan, node, facts).find((p) => given.has(p.key) && p.pull?.state === 'CLOSED');
  if (closed) return err(`${closed.ref} was closed without a merge, so it holds none of the work of ${node.id}`);
  const missing = livePulls(state.plan, node, facts).filter((p) => !given.has(p.key)).map((p) => p.ref);
  if (missing.length) return err(`${node.id} also has ${missing.join(', ')}; name every pull request of the node`);
  return ok([...new Set(node.prs.filter((r) => given.has(key(r))))].sort());
}

function clearRevert(state, node, given, note, facts) {
  if (!note?.trim()) return err('--revert-cleared needs --note <why>');
  const open = openReverts(state.plan, node, facts);
  const wanted = given.toLowerCase();
  const sameRef = (by) => REF_RE.test(given) && REF_RE.test(by) && parseRef(state.plan, by).key === parseRef(state.plan, given).key;
  const isSha = /^[0-9a-f]{7,40}$/.test(wanted);
  const hit = open.find((r) => sameRef(r.by) || (isSha && (r.by.startsWith(wanted) || r.sha?.startsWith(wanted))));
  if (hit) return ok({ by: hit.by, note: note.trim() });
  return err(`${given} is not a suspected revert of ${node.id}${open.length ? ` (suspected: ${open.map((r) => r.by).join(', ')})` : '; none is known, run sync first'}`);
}

/** Confirm the pull requests of a node, clear a suspected revert, or both. input: { prs, revert, note } */
export function complete(state, id, input, facts, now) {
  const node = state.nodes.get(id);
  if (!node) return err(`no node ${id}`);
  const entry = { ...deliveryOf(state.plan, id) };
  const said = [];
  if (input.prs) {
    const set = confirmSet(state, node, input.prs, facts);
    if (!set.ok) return set;
    Object.assign(entry, { prs: set.value, date: today(now) });
    said.push(`confirmed ${set.value.join(', ')} as all pull requests of ${id}`);
  }
  if (input.revert) {
    const cleared = clearRevert(state, node, input.revert, input.note, facts);
    if (!cleared.ok) return cleared;
    entry.reverts = [...(entry.reverts ?? []), { ...cleared.value, date: today(now) }];
    said.push(`cleared ${cleared.value.by} as a revert of ${id}`);
  }
  store(state, id, entry);
  logRevision(state, now, 'complete', `${said.join('; ')}${input.note?.trim() ? `: ${input.note.trim()}` : ''}`, { node: id });
  const problem = input.prs ? setProblem(state.plan, node, facts) : '';
  return ok({ text: said.join('\n'), data: { id, delivery: entry }, notes: problem ? [`${id} stays locked for its dependents: ${problem}`] : [] });
}

/** The checks named in `accept`, as Map<index, reason or null>, where null means met. */
function readVerdicts(node, met, unmet) {
  const verdicts = new Map();
  for (const [text, reason] of [...met.map((n) => [n, null]), ...unmet.map((u) => [u.split('=')[0], u.slice(u.indexOf('=') + 1).trim()])]) {
    const n = Number(text);
    if (!/^\s*[0-9]+\s*$/.test(text) || n < 1 || n > node.acceptance.length) return err(`${node.id} has no check ${text} (1 to ${node.acceptance.length})`);
    if (reason === '') return err(`check ${n}: --unmet needs a reason, as "${n}=<reason>"`);
    if (verdicts.has(n - 1)) return err(`check ${n} is named twice`);
    verdicts.set(n - 1, reason);
  }
  const bare = unmet.find((u) => !u.includes('='));
  return bare === undefined ? ok(verdicts) : err(`--unmet must look like "3=<reason>" (got ${bare})`);
}

/**
 * Record which checks the merged work met. input: { met: [text], unmet: ["n=reason"], covered: bool, reason, guards }.
 * The node becomes `done` only when every check is met and its title is covered.
 */
export function accept(state, id, input, facts, policy, now) {
  const node = state.nodes.get(id);
  if (!node) return err(`no node ${id}`);
  if (!input.covered && !input.reason?.trim()) return err('--title-covered no needs --reason <what is missing>');
  const verdicts = readVerdicts(node, input.met, input.unmet);
  if (!verdicts.ok) return verdicts;
  if (node.status === 'done') return err(`${id} is already done; set its status back first to judge it again`);
  // Judged as if nothing were unmet yet: this command is what records or lifts that.
  const { titleUncovered: _old, ...entry } = deliveryOf(state.plan, id);
  const bare = { ...state.plan, delivery: { ...state.plan.delivery, [id]: entry } };
  const merged = usable(bare, { ...node, acceptance: [] }, facts, policy);
  if (!merged.ok) return err(`cannot accept ${id}: ${merged.detail} [${merged.code}]`);
  const evidence = livePulls(state.plan, node, facts).map((p) => `${p.ref}@${p.pull.mergeCommit}`).join(', ');
  for (const [i, reason] of verdicts.value) {
    const { evidence: _e, unmet: _u, ...item } = settleCheckoff(node.acceptance[i]);
    node.acceptance[i] = reason === null ? { ...item, done: true, evidence } : { ...item, done: false, unmet: reason };
  }
  const isDone = input.covered && node.acceptance.every((item) => item.done || isPendingCheckoff(item));
  if (isDone && node.acceptance.some(isPendingCheckoff)) {
    const reviewed = needsNode(input.guards, id, 'accepting the worker checkoffs');
    if (!reviewed.ok) return reviewed;
    node.acceptance = node.acceptance.map((item) => isPendingCheckoff(item) ? { ...settleCheckoff(item), done: true, evidence } : item);
  }
  if (isDone) Object.assign(node, { status: 'done', blockedReason: '' });
  store(state, id, input.covered ? entry : { ...entry, titleUncovered: input.reason.trim() });
  const left = node.acceptance.flatMap((a, i) => (a.done ? [] : [i + 1]));
  const open = [left.length ? `check(s) ${left.join(', ')} not met` : '', input.covered ? '' : 'title not covered'].filter(Boolean).join('; ');
  const outcome = isDone ? 'done' : `not done: ${open}`;
  logRevision(state, now, 'accept', `${id}: ${outcome}`, { node: id });
  const reports = node.acceptance.flatMap((item, i) => {
    const { checkoff } = item;
    const reported = otherObservation(item);
    return [
      ...(isStaleCheckoff(item) ? [`check ${i + 1}: criterion changed after worker checkoff`] : []),
      ...(checkoff ? [`check ${i + 1}, checked by ${checkoff.by} (data): ${checkoff.text}`] : []),
      ...(reported ? [`check ${i + 1}, reported by ${reported.by} (data): ${reported.text}`] : []),
    ];
  });
  return ok({ text: [`${id} is ${outcome}`, ...reports].join('\n'), data: { id, done: isDone, open: left, titleCovered: input.covered, node } });
}

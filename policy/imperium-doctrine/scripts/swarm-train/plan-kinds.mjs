// What a finding of the plan review does (skill swarm, train.md): it holds its forest back, or it is a remark that travels
// to the builder. The script decides by the closed list, never the critic's word alone.
import { join } from 'node:path';
import { readJson, readKind, writeJson } from './state.mjs';

// swarm-train:kinds:begin (the same text in workflows/plan-check.js; swarm-roadmap.js holds what it needs of it)
export const BLOCKS = {
  'cannot-build': 'a builder would fail, or build the wrong thing, with this text',
  collision: 'both forests create or replace one file, own the same type, interface, schema or behaviour, one needs what the other changes there, or their changes contradict each other; thing names it',
  impossible: 'an acceptance item cannot be met, or contradicts another',
  'no-item': 'something the node promises has no acceptance item at all',
  'missing-dependency': 'it depends on work that does not exist or is not in the graph',
  'security-mark': 'a needed security mark is missing',
};
/** A finding without a kind is of the older form, where each one was a stop. */
export const isBlock = (x) => typeof x === 'string' || !x?.kind || (x.kind === 'blocks' && Object.hasOwn(BLOCKS, x.line) && Boolean(x.failure?.trim()));
export const wordsOf = (x) => (typeof x === 'string' ? x : [x.text, x.failure && x.failure !== x.text ? `(${x.line ? `${x.line}: ` : ''}${x.failure})` : ''].filter(Boolean).join(' '));
/** What a critic called a block blocks nothing without its line, failure or thing; `missing` says which. Asked of each new finding only: a block recorded before stays until it is answered. */
export const exact = (x) => {
  if (x?.kind !== 'blocks') return x;
  const missing = !Object.hasOwn(BLOCKS, x.line ?? '') ? 'line' : !x.failure?.trim() ? 'failure' : x.line === 'collision' && !x.thing?.trim() ? 'thing' : '';
  return missing ? { ...x, kind: 'remark', missing } : x;
};
// swarm-train:kinds:end

/** New remarks of one critic on one node; more are left out. */
const MOST = 3;
const flat = (text) => String(text ?? '').replace(/\s+/g, ' ').trim();

/** What a verdict was given for, kept so that the next critic hears what changed. */
export const partsOf = (n) => ({ title: n.title, scope: n.brief || '', repo: n.repo, forest: n.forest || '', security: n.security, paths: [...n.paths || []].sort(), depends: [...n.deps || []].sort(), acceptance: n.acceptance });
/** The parts of `now` that differ from `seen`, in the words a finding uses in `about`; null when nothing is known. */
export function changesOf(seen, now) {
  if (!seen) return null;
  const changed = Object.keys(now).filter((key) => key !== 'acceptance' && JSON.stringify(now[key]) !== JSON.stringify(seen[key]));
  now.acceptance.forEach((item, i) => { if (!seen.acceptance.includes(item)) changed.push(`item ${i + 1}`); });
  const gone = seen.acceptance.filter((item) => !now.acceptance.includes(item));
  return { changed, gone };
}
/** The one part that `about` names, or null: a list, an unknown word or a number without an item names none. */
function partOf(about, parts) {
  const item = /^(?:acceptance )?(?:item )?#?(\d+)\.?$/i.exec(flat(about));
  if (item) return parts.acceptance[item[1] - 1] === undefined ? null : { item: flat(parts.acceptance[item[1] - 1]) };
  const key = flat(about).toLowerCase();
  return key !== 'acceptance' && Object.hasOwn(parts, key) ? { key } : null;
}
/** Whether a part reads the same in `from` and `to`; an item by its text, wherever it stands. */
const same = ({ item, key }, from, to) => (key ? JSON.stringify(from[key]) === JSON.stringify(to[key]) : to.acceptance.some((other) => flat(other) === item));

/** What still blocks a node: the blocks of earlier readings that no critic has answered, and those found since. */
export const blocksOf = (marker) => [...marker?.before || [], ...(marker?.findings || []).filter(isBlock)];
const remarksIn = (marker) => (marker?.findings || []).filter((x) => !isBlock(x));
/** The remarks that stay when a node is reviewed again, each with the present number of its item; those on changed text go. */
export function keptRemarks(marker, now) {
  const [kept, dropped] = [[], []];
  for (const x of remarksIn(marker)) {
    const part = marker.parts && partOf(x.about, marker.parts);
    if (part && !same(part, marker.parts, now)) dropped.push({ text: wordsOf(x), why: 'its text was changed' });
    else kept.push(part?.item ? { ...x, about: `item ${now.acceptance.findIndex((item) => flat(item) === part.item) + 1}` } : x);
  }
  return { kept, dropped };
}

/**
 * The findings of one verdict as they are stored, and the remarks left out. `seen` is what the last full reading read. Only a
 * remark that names one part which is still the same is left out for it; in doubt it stays. `downgraded` are those a critic
 * called blocks and that lack what makes one: they are always kept as remarks, and root hears of them.
 */
export function sorted(list, { seen, now, earlier } = {}) {
  const [found, dropped, downgraded] = [[], [], []];
  let count = 0;
  for (const x of list.map(exact)) {
    if (typeof x === 'string') { if (x.trim()) found.push(x); continue; }
    const text = flat(x?.text) || flat(x?.failure);
    if (!text) continue;
    const more = { ...(flat(x.line) ? { line: flat(x.line) } : {}), ...(flat(x.failure) ? { failure: flat(x.failure) } : {}), ...(flat(x.thing) ? { thing: flat(x.thing) } : {}), ...(flat(x.about) ? { about: flat(x.about) } : {}), text };
    if (isBlock(x)) { found.push({ ...(x.kind ? { kind: 'blocks' } : {}), ...more }); continue; }
    if (x.missing) { found.push({ kind: 'remark', ...more }); downgraded.push({ text: wordsOf(more), missing: x.missing }); continue; }
    // What was a stop before and is none by the list is kept as a remark, never lost.
    const repeated = Boolean(x.earlier) && earlier;
    const part = seen && now && partOf(x.about, now);
    const why = repeated ? '' : part && same(part, now, seen) ? 'new, and on text that was read before' : x.kind === 'remark' && ++count > MOST ? `more than ${MOST} of one critic` : '';
    if (why) dropped.push({ text: wordsOf(more), why });
    else found.push({ kind: 'remark', ...more });
  }
  return { found, dropped, downgraded };
}
/** Two lists without a finding that both hold; where one holds it as a block, it blocks. */
export const joined = (one, two) => {
  const all = [...one, ...two];
  return [...new Map([...all, ...all.filter(isBlock)].map((x) => [wordsOf(x), x])).values()];
};

const leftOutFile = (state) => join(state, 'plan-left-out.json');
/** Every finding that was not counted, with the node and the reason, so that nothing goes unseen. */
export const leftOut = (state) => readJson(leftOutFile(state)) || [];
export function leaveOut(state, node, rows) {
  if (!rows.length) return;
  const all = [...leftOut(state), ...rows.map(({ text, why }) => ({ node, text, why }))];
  writeJson(leftOutFile(state), [...new Map(all.map((x) => [JSON.stringify(x), x])).values()]);
}

/** The remarks of a node by the ids a builder answers. */
const numbered = (entry) => remarksIn(entry).map((x, i) => ({ id: `${entry.id} R${i + 1}`, text: wordsOf(x) }));
/** { forest, id, text, answer } of every remark of the plan, or of the named nodes or forests; answers from the built markers. */
export function remarksOf(state, { for: wanted } = {}) {
  const names = String(wanted || '').split(',').map((id) => id.trim()).filter(Boolean);
  const answers = new Map(readKind(state, 'built').flatMap((mark) => (mark.remarks || []).filter((x) => x?.id && flat(x.answer)).map((x) => [flat(x.id).toLowerCase(), flat(x.answer)])));
  return readKind(state, 'planned').filter((entry) => !['waiting', 'moved'].includes(entry.verdict) && (!names.length || names.includes(entry.id) || names.includes(entry.forest)))
    .flatMap((entry) => numbered(entry).map((x) => ({ forest: entry.forest, ...x, answer: answers.get(x.id.toLowerCase()) || '' })));
}
/** The remarks a built forest left without an answer. swarm-roadmap.js writes the same finding from the builder's reply. */
export const unansweredOf = (state, forest) => remarksOf(state, { for: forest }).filter((x) => x.forest === forest && !x.answer).map((x) => x.id);
export const unansweredFinding = (id, forest, where) => ({ id: `remark-${id.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`, severity: 'low', where, scenario: `remark ${id} of the plan review has no answer`, fix: 'cover the case, or say why it does not belong to the promise', test: 'the answer', forest });

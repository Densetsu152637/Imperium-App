// The history of a live plan: .plan.history.jsonl beside plan.json, one line per edit, written under the plan lock and kept
// out of Git. It names who changed which fields of which nodes, and the revisions before and after. It never holds text of
// the plan, only the names of fields.
import fs from 'node:fs';
import path from 'node:path';
import { attempt, ok } from './result.mjs';
import { stringify } from './store.mjs';

export const HISTORY_FILE = '.plan.history.jsonl';

/** Names of the keys whose values differ between two objects. */
const changedKeys = (a, b) => [...new Set([...Object.keys(a ?? {}), ...Object.keys(b ?? {})])].filter((k) => stringify(a?.[k] ?? null) !== stringify(b?.[k] ?? null)).sort();

/** The line for one edit. who: { at, actor, host, session, command }. change: { before, after, written, was(id), now(id) }. */
export function historyLine(who, { before, after, written, was, now }) {
  const nodes = written.map((id) => ({ id, fields: before.nodes.has(id) ? changedKeys(before.nodes.get(id), after.nodes.get(id)) : ['added'], before: was(id), after: now(id) }));
  const gone = [...before.nodes.keys()].filter((id) => !after.nodes.has(id)).map((id) => ({ id, fields: ['removed'], before: was(id), after: null }));
  const plan = changedKeys(before.plan, after.plan);
  return { v: 1, ...who, nodes: [...nodes, ...gone], ...(plan.length ? { plan } : {}) };
}

/** Add a line. A line that a killed process left unfinished is closed first, so it spoils only itself. */
export function appendHistory(dir, line) {
  return attempt(() => {
    const fd = fs.openSync(path.join(dir, HISTORY_FILE), 'a+');
    try {
      const { size } = fs.fstatSync(fd);
      const last = Buffer.alloc(1);
      if (size > 0) fs.readSync(fd, last, 0, 1, size - 1);
      fs.writeSync(fd, `${size > 0 && last[0] !== 10 ? '\n' : ''}${JSON.stringify(line)}\n`);
    } finally {
      fs.closeSync(fd);
    }
  });
}

/** The lines of a history that fit { id, actor, since }, oldest first, and how many lines could not be read. */
export function readHistory(dir, { id, actor, since } = {}) {
  const text = attempt(() => fs.readFileSync(path.join(dir, HISTORY_FILE), 'utf8'));
  const rows = (text.ok ? text.value : '').split('\n').filter(Boolean).map((l) => attempt(() => JSON.parse(l)));
  const isLine = (r) => r.ok && r.value?.v === 1 && Array.isArray(r.value.nodes);
  const lines = rows.filter(isLine).map((r) => r.value)
    .filter((l) => (!id || l.nodes.some((n) => n.id === id)) && (!actor || l.actor === actor) && (!since || l.at >= since));
  return ok({ lines, unreadable: rows.filter((r) => !isLine(r)).length });
}

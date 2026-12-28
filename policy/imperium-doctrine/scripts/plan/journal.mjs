// The answers of a sync that has not finished a repository yet, kept beside its facts. A run that is cut off, even killed,
// loses nothing: the next one replays these answers, asks only for the rest, and then reads once more what changed since.
// Answers are found by the exact request, so a request that depends on something newer is simply asked again.
import fs from 'node:fs';
import path from 'node:path';
import { attempt } from './result.mjs';

const FORMAT = 1;
const MAX_AGE_MS = 24 * 3600000;

/** Open the journal in `file`: { startedAt, replayed(), get(key), put(key, text), close() }. An old or damaged one starts anew. */
export function openJournal(file, now) {
  const lines = attempt(() => fs.readFileSync(file, 'utf8').split('\n'));
  const rows = (lines.ok ? lines.value : []).map((l) => attempt(() => JSON.parse(l))).filter((r) => r.ok).map((r) => r.value);
  const head = rows[0];
  const isUsable = head?.format === FORMAT && Number.isFinite(Date.parse(head.startedAt)) && Math.abs(now - Date.parse(head.startedAt)) < MAX_AGE_MS;
  const answers = new Map(isUsable ? rows.slice(1).filter((r) => typeof r?.key === 'string' && typeof r.text === 'string').map((r) => [r.key, r.text]) : []);
  // Without a place to write, the run goes on; it only cannot be resumed.
  const append = (row) => attempt(() => fs.appendFileSync(file, `${JSON.stringify(row)}\n`));
  const startedAt = isUsable ? head.startedAt : now.toISOString();
  if (isUsable) append({}); // ends a line that was cut in half
  else {
    attempt(() => fs.mkdirSync(path.dirname(file), { recursive: true }));
    attempt(() => fs.writeFileSync(file, `${JSON.stringify({ format: FORMAT, startedAt })}\n`));
  }
  let used = 0;
  return {
    startedAt,
    replayed: () => used,
    get(key) {
      if (answers.has(key)) used += 1;
      return answers.get(key);
    },
    put: (key, text) => append({ key, text }),
    close: () => attempt(() => fs.rmSync(file, { force: true })),
  };
}

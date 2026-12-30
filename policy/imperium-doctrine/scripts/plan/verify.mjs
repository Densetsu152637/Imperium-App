// Two looks at a live plan that change nothing: `history --verify` finds edits that went past the tool, and `live adopt`
// compares another copy of the plan with it. Both hold the publish lock, so that no publish moves things meanwhile.
import path from 'node:path';
import { readHistory } from './history.mjs';
import { isPrimary } from './live-primary.mjs';
import { differing } from './merge3.mjs';
import { filesAt, filesOnDisk, refsNow, strangersIn } from './plan-git.mjs';
import { holdPublishLock } from './publish.mjs';
import { err, idCompare, ok, usageErr } from './result.mjs';
import { readPlanDir, stringify, withLock } from './store.mjs';
import { clean } from './text.mjs';

/** How many plan files are neither as on the target branch nor as in the newest batch. */
export function unpublished(ctx) {
  const refs = isPrimary(ctx.live) ? ok({ batches: [] }) : refsNow(ctx.live);
  const newest = refs.ok ? refs.value.batches.at(-1)?.sha : null;
  const sides = refs.ok ? [filesAt(ctx.live, 'HEAD'), ...(newest ? [filesAt(ctx.live, newest)] : [])] : [refs];
  const now = sides.find((r) => !r.ok) ?? filesOnDisk(ctx.live);
  return now.ok ? ok(differing(sides[0].value, now.value).filter((name) => sides.every((side) => side.value.get(name) !== now.value.get(name))).length) : now;
}

export function verifyHistory(ctx) {
  const found = holdPublishLock(ctx, () => withLock(ctx.dir, () => {
    const [head, now] = [filesAt(ctx.live, ctx.live.auditBase ?? 'HEAD'), filesOnDisk(ctx.live)];
    return [head, now].find((r) => !r.ok) ?? ok(strangersIn(ctx, head.value, now.value));
  }, ctx));
  if (!found.ok) return found;
  const { value: { unreadable } } = readHistory(ctx.dir);
  const text = [
    ...found.value.map((s) => `${clean(s.id)}: ${s.why}`),
    ...(found.value.length ? ['These edits did not go through this tool. Look at them before you publish.'] : []),
    ...(unreadable ? [`${unreadable} line(s) of the history are cut off or damaged`] : []),
  ];
  const isClean = text.length === 0;
  return ok({ text: isClean ? 'every file matches its last recorded edit' : text.join('\n'), data: { strangers: found.value, unreadable }, code: isClean ? 0 : 1 });
}

const show = (v) => clean(typeof v === 'string' ? v : JSON.stringify(v), 160);

/** live adopt --from <folder> --dry-run: where another copy of the plan differs from the live one, field by field. */
export function adoptCommand(ctx, f) {
  const from = f.from?.at(-1);
  if (!from || !f['dry-run']) return usageErr('usage: live adopt --from <folder of another copy> --dry-run. It only shows the differences; take over what is still valid with normal edits');
  if (!ctx.live) return err('live adopt compares with a live plan; give --plan @<name>');
  return holdPublishLock(ctx, () => {
    const read = [path.resolve(ctx.cwd, from), ctx.dir].map((dir) => withLockIfLive(ctx, dir, () => readPlanDir(dir)));
    const failed = read.find((r) => !r.ok);
    if (failed) return failed;
    const [other, live] = read.map((r) => new Map(r.value.nodes.map((n) => [n.id, n])));
    const rows = [...new Set([...other.keys(), ...live.keys()])].sort(idCompare).flatMap((id) => {
      const [a, b] = [other.get(id), live.get(id)];
      if (!a || !b) return [{ id, only: a ? 'other' : 'live' }];
      const fields = [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((k) => stringify(a[k] ?? null) !== stringify(b[k] ?? null)).sort();
      return fields.length ? [{ id, fields: fields.map((field) => ({ field, other: a[field] ?? null, live: b[field] ?? null })) }] : [];
    });
    const lines = rows.flatMap((r) => (r.only ? [`${r.id}: only in the ${r.only === 'live' ? 'live plan' : 'other copy'}`] : [`${r.id}:`, ...r.fields.map((x) => `  ${x.field}: there ${show(x.other)} | live ${show(x.live)}`)]));
    return ok({ text: lines.join('\n') || 'both are the same', data: { nodes: rows, problems: read[0].value.problems.length } });
  });
}
/** The live plan is read under its lock; the other copy is only looked at. */
const withLockIfLive = (ctx, dir, fn) => (dir === ctx.dir ? withLock(dir, fn, ctx) : fn());

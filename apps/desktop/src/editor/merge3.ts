// A three-way merge by lines (D9): what the user and the file each changed since the loaded text.
// Changes that do not touch each other are both kept; overlapping ones are reported, never guessed.

/** Lines `start` to `end` (not included) of the base, replaced by `lines`. */
type Hunk = { start: number; end: number; lines: string[] };

/** A conflict, as the range of base lines both sides changed. */
export type Conflict = { start: number; end: number };
export type Merged = { ok: true; text: string } | { ok: false; conflicts: Conflict[] };

/** Past this many compared pairs the whole differing middle counts as one change. */
const MAX_PAIRS = 4_000_000;

export function hunks(base: string[], side: string[]): Hunk[] {
  let head = 0;
  while (head < base.length && head < side.length && base[head] === side[head]) head += 1;
  let tail = 0;
  while (tail < base.length - head && tail < side.length - head && base[base.length - 1 - tail] === side[side.length - 1 - tail]) tail += 1;
  const a = base.slice(head, base.length - tail);
  const b = side.slice(head, side.length - tail);
  if (a.length === 0 && b.length === 0) return [];
  if (a.length * b.length > MAX_PAIRS) return [{ start: head, end: head + a.length, lines: b }];
  // The longest common subsequence, as lengths from each pair to the end.
  const width = b.length + 1;
  const common = new Uint32Array((a.length + 1) * width);
  for (let i = a.length - 1; i >= 0; i -= 1) {
    for (let j = b.length - 1; j >= 0; j -= 1) {
      common[i * width + j] = a[i] === b[j] ? common[(i + 1) * width + j + 1] + 1 : Math.max(common[(i + 1) * width + j], common[i * width + j + 1]);
    }
  }
  const found: Hunk[] = [];
  let open: Hunk | null = null;
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      open = null;
      i += 1;
      j += 1;
      continue;
    }
    if (!open) found.push((open = { start: head + i, end: head + i, lines: [] }));
    if (j >= b.length || (i < a.length && common[(i + 1) * width + j] >= common[i * width + j + 1])) {
      i += 1;
      open.end += 1;
    } else {
      open.lines.push(b[j]);
      j += 1;
    }
  }
  return found;
}

const same = (a: Hunk, b: Hunk) => a.start === b.start && a.end === b.end && a.lines.join("\n") === b.lines.join("\n");
/** Overlapping, or inserting at a place the other also changed. */
const touches = (a: Hunk, b: Hunk) => (a.start < b.end && b.start < a.end) || a.start === b.start;

export function merge3(base: string, mine: string, theirs: string): Merged {
  const lines = (text: string) => text.replace(/\r\n?/g, "\n").split("\n");
  const original = lines(base);
  const ours = hunks(original, lines(mine));
  const file = hunks(original, lines(theirs));
  const conflicts = ours.flatMap((a) => file.filter((b) => touches(a, b) && !same(a, b)).map((b) => ({ start: Math.min(a.start, b.start), end: Math.max(a.end, b.end) })));
  if (conflicts.length > 0) return { ok: false, conflicts };
  const all = [...ours, ...file.filter((b) => !ours.some((a) => same(a, b)))].sort((a, b) => a.start - b.start || a.end - b.end);
  const out: string[] = [];
  let at = 0;
  for (const hunk of all) {
    out.push(...original.slice(at, hunk.start), ...hunk.lines);
    at = hunk.end;
  }
  out.push(...original.slice(at));
  return { ok: true, text: out.join("\n") };
}

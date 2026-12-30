// The decision behind `publish`, pure, so that a model test can try it with random sequences of events. It has one rule:
// nothing on the target branch changes the live plan by itself. A side is a Map from file name to content ID; a missing file
// has none.

/** The fields that two contents give different values, each content as an object or null for a missing file. The ID stands for the file itself. */
export function changedFields(a, b) {
  if (!a || !b) return a === b ? [] : b ? Object.keys(b) : ['id'];
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((k) => JSON.stringify(a[k]) !== JSON.stringify(b[k]));
}

/** Names whose content differs between two sides. */
export const differing = (a, b) => [...new Set([...a.keys(), ...b.keys()])].filter((name) => a.get(name) !== b.get(name)).sort();

/** Is every one of these contents something that we pushed, each in a later batch than the one before? */
function isArrival(steps, pushed) {
  let at = 0;
  return steps.every((content) => { const next = pushed.indexOf(content, at); at = next + 1; return next >= 0; });
}

/**
 * Files that somebody else changed on the target branch, where the live plan has something else now.
 *   old     the target branch at the last publish
 *   live    the live plan now
 *   base    the target branch now
 *   way     file name -> every content that the target branch gave it since `old`, in order; null when it does not continue
 *           `old`, after a forced push or in a shallow clone. Then nobody can tell, and every file that we pushed is shown
 *   pushed  file name -> every content that batches made since `old` brought, in the order of the batches
 * Only a way that goes from one of our batches to a later one is our own arrival. A revert is not, also if it ends at `old`.
 */
function foreignTo({ old, live, base, way = new Map(), pushed = new Map() }) {
  const moved = new Set([...differing(old, base), ...(way ?? pushed).keys()]);
  return [...moved].sort().filter((name) => {
    const end = base.get(name);
    if (end === live.get(name)) return false;
    if (!way) return true;
    const steps = way.get(name) ?? [];
    const last = steps.length ? steps.at(-1) : old.get(name);
    // A merge can reach old through a second parent, leaving the first-parent walk without the final change.
    const complete = last === end ? steps : [...steps, end];
    return !isArrival(complete, pushed.get(name) ?? []);
  });
}

/**
 * Decide file by file; the sides as above. take: file name -> 'main' or 'live', root's answer.
 * Returns { merged: Map, asked: [name], takenIn: [name] }: what the next batch holds, the files that need an answer of root and
 * have none, and those that get the content of the target branch because root said so.
 */
export function decide({ take = new Map(), ...sides }) {
  const { live, base } = sides;
  const foreign = foreignTo(sides);
  const takenIn = foreign.filter((name) => take.get(name) === 'main');
  const merged = new Map(live);
  for (const name of takenIn) if (base.has(name)) merged.set(name, base.get(name)); else merged.delete(name);
  return { merged, asked: foreign.filter((name) => !take.has(name)), takenIn };
}

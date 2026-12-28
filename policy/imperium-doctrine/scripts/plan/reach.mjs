// Graph reach, shared by the plan tool and the page that `view` writes, so both count the same way.
// The page inlines this file, so it imports nothing.

/** Every id reachable from start through next(id), nearest first, without start itself. Safe on a cycle. */
export function reach(start, next) {
  const seen = new Set([start]);
  // A Set iterator also visits what is added during the walk.
  for (const id of seen) for (const n of next(id)) seen.add(n);
  seen.delete(start);
  return [...seen];
}

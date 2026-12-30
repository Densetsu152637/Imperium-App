// Work on the schedule's local edges only. Iterative traversal keeps deep plans off the call stack.
import { idCompare } from './result.mjs';

function finishOrder(keys, edges) {
  const done = new Set();
  const order = [];
  for (const root of keys) {
    if (done.has(root)) continue;
    done.add(root);
    const stack = [{ id: root, next: edges.get(root).values() }];
    while (stack.length) {
      const frame = stack.at(-1);
      const edge = frame.next.next();
      if (edge.done) {
        order.push(frame.id);
        stack.pop();
      } else if (edges.has(edge.value.to) && !done.has(edge.value.to)) {
        done.add(edge.value.to);
        stack.push({ id: edge.value.to, next: edges.get(edge.value.to).values() });
      }
    }
  }
  return order.reverse();
}

/** Build a reverse index for traversing dependencies back toward their consumers. */
export function dependentsOf(edges) {
  const incoming = new Map([...edges.keys()].map((key) => [key, new Set()]));
  for (const [from, outgoing] of edges) {
    for (const { to } of outgoing) incoming.get(to)?.add(from);
  }
  return incoming;
}

function componentOf(root, incoming, seen) {
  const pending = new Set([root]);
  seen.add(root);
  for (const key of pending) {
    for (const from of incoming.get(key)) {
      if (seen.has(from)) continue;
      seen.add(from);
      pending.add(from);
    }
  }
  return [...pending].sort(idCompare);
}

function cycleThrough(from, to, component, edges) {
  const prev = new Map([[to, null]]);
  for (const [key] of prev) {
    if (key === from) break;
    for (const edge of edges.get(key)) {
      if (component.has(edge.to) && !prev.has(edge.to)) prev.set(edge.to, key);
    }
  }
  const route = [];
  for (let key = from; key !== null; key = prev.get(key)) route.push(key);
  return [from, ...route.reverse()];
}

/** A path for each cyclic acceptance edge and one ordinary gate or dependency path per cyclic component. */
export function scheduleCycles(edges, incoming) {
  const seen = new Set();
  const components = finishOrder([...edges.keys()].sort(idCompare), edges)
    .flatMap((key) => seen.has(key) ? [] : [componentOf(key, incoming, seen)]);
  return components.flatMap((ids) => {
    const members = new Set(ids);
    const internal = ids.flatMap((from) => edges.get(from).filter(({ to }) => members.has(to)).map((edge) => ({ from, ...edge })));
    if (!internal.length) return [];
    const gate = internal.find(({ from, to }) => from.startsWith('gate ') || to.startsWith('gate '));
    const external = internal.find(({ from, to }) => from.includes(':') !== to.includes(':'));
    const annotated = internal.filter(({ check }) => check !== undefined);
    const probes = [...new Set([external, gate, ...annotated, !(external || gate || annotated.length) && internal[0]].filter(Boolean))];
    const cycles = probes.map((edge) => ({ ...edge, path: cycleThrough(edge.from, edge.to, members, edges) }));
    return [{ members: ids, cycles, internal }];
  });
}

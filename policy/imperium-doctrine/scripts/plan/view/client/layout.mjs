// Positions for a small dependency drawing: columns from left (finishes first) to right (waits). Pure and deterministic.

export const NODE = { width: 216, height: 66, gapX: 84, gapY: 18, margin: 16 };
/** Height of the lane kept free where a link passes a column, so that it never runs behind an item. */
const LANE = 8;

/** Column of each id: one more than the furthest column among what it waits for here. A cycle is cut, not followed. */
function columnsOf(ids, before) {
  const column = new Map();
  const visit = (id) => {
    if (column.has(id)) return column.get(id);
    column.set(id, 0);
    column.set(id, Math.max(-1, ...before.get(id).map(visit)) + 1);
    return column.get(id);
  };
  ids.forEach(visit);
  return column;
}

/** The keys a link passes from its first to its last column. Links from the same item share their lanes. */
function route(link, columnOf) {
  const lanes = [];
  // An ID has no line break, so a lane's key never equals one.
  for (let c = columnOf.get(link.from) + 1; c < columnOf.get(link.to); c++) lanes.push(`${link.from}\n${c}`);
  return [link.from, ...lanes, link.to];
}

/** Give each entry of a column its vertical middle, with the column centred on zero. */
function stack(column, heightOf, middle) {
  const total = column.reduce((sum, k) => sum + heightOf(k) + NODE.gapY, -NODE.gapY);
  let y = -total / 2;
  for (const k of column) {
    middle.set(k, y + heightOf(k) / 2);
    y += heightOf(k) + NODE.gapY;
  }
  return total;
}

/** Order a column by the average height of each entry's neighbours, which keeps linked items near each other. */
function orderBy(column, neighbours, middle) {
  const weight = new Map(column.map((k) => {
    const near = neighbours.get(k).map((n) => middle.get(n));
    return [k, near.length ? near.reduce((a, b) => a + b, 0) / near.length : middle.get(k)];
  }));
  return column.toSorted((a, b) => weight.get(a) - weight.get(b));
}

/**
 * Lay out ids and links { from, to }: { width, height, at: Map<id, { x, y }>, paths }. paths has one list of points per
 * link, in order: pairs of points across each free lane between the right side of from and the left side of to.
 */
export function layoutGraph(ids, links) {
  const before = new Map(ids.map((id) => [id, links.filter((l) => l.to === id).map((l) => l.from)]));
  const columnOf = columnsOf(ids, before);
  const items = new Set(ids);
  const routes = links.map((l) => route(l, columnOf));
  for (const r of routes) r.forEach((k, i) => { if (!items.has(k)) columnOf.set(k, columnOf.get(r[0]) + i); });
  const left = new Map([...columnOf.keys()].map((k) => [k, new Set()]));
  const right = new Map([...columnOf.keys()].map((k) => [k, new Set()]));
  for (const r of routes) for (let i = 1; i < r.length; i++) { left.get(r[i]).add(r[i - 1]); right.get(r[i - 1]).add(r[i]); }
  const neighbours = (side) => new Map([...side].map(([k, set]) => [k, [...set]]));
  const [toLeft, toRight] = [neighbours(left), neighbours(right)];

  const columns = Array.from({ length: Math.max(-1, ...columnOf.values()) + 1 }, () => []);
  for (const [k, c] of columnOf) columns[c].push(k);
  const heightOf = (k) => (items.has(k) ? NODE.height : LANE);
  const middle = new Map();
  const heights = columns.map((c) => stack(c, heightOf, middle));
  for (let sweep = 0; sweep < 4; sweep++) {
    const forward = sweep % 2 === 0;
    for (const c of forward ? [...columns.keys()] : [...columns.keys()].reverse()) {
      columns[c] = orderBy(columns[c], forward ? toLeft : toRight, middle);
      heights[c] = stack(columns[c], heightOf, middle);
    }
  }
  const tall = Math.max(0, ...heights);
  const x = (k) => NODE.margin + columnOf.get(k) * (NODE.width + NODE.gapX);
  const y = (k) => NODE.margin + tall / 2 + middle.get(k);
  return {
    width: 2 * NODE.margin + columns.length * (NODE.width + NODE.gapX) - NODE.gapX, height: 2 * NODE.margin + tall,
    at: new Map(ids.map((id) => [id, { x: x(id), y: y(id) - NODE.height / 2 }])),
    paths: routes.map((r) => r.flatMap((k, i) => [i > 0 && [x(k), y(k)], i < r.length - 1 && [x(k) + NODE.width, y(k)]].filter(Boolean))),
  };
}

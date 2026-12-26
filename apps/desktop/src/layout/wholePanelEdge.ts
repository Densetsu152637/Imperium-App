type Span = { top: number; bottom: number };

/** Find the last lower edge that does not cross any of the supplied lines or controls. */
export function wholePanelEdge(bottom: number, spans: Span[]): number {
  let edge = bottom;
  // A box crossed after moving the edge up can only start above the previous box.
  for (const span of spans.toSorted((a, b) => b.top - a.top)) {
    if (span.top < edge && span.bottom > edge) edge = span.top;
  }
  return edge;
}

type BorderedBox = Span & { contents: Span[] };

/**
 * Fit whole bordered boxes when that leaves useful content. Otherwise, let a box flow past
 * the edge if it encloses an independently fitting line or control. The edge never intersects an atomic span.
 */
export function restingPanelEdge(
  top: number,
  bottom: number,
  atoms: Span[],
  boxes: BorderedBox[],
  useful: Span[] = atoms,
): number {
  const fits = (atom: Span, edge: number) => atom.top >= top && atom.bottom <= edge;
  const leavesUsefulContent = (edge: number) => useful.some((atom) => fits(atom, edge));
  const strict = wholePanelEdge(bottom, [...atoms, ...boxes]);
  if (leavesUsefulContent(strict)) return strict;

  let edge = wholePanelEdge(bottom, atoms);
  while (leavesUsefulContent(edge)) {
    const blocking = boxes.filter((box) =>
      box.top < edge && edge < box.bottom && !box.contents.some((atom) => fits(atom, edge)),
    );
    if (!blocking.length) return edge;
    // Move above the blocking boxes. If another box loses its fitting descendant, the next
    // pass treats it as blocking too. Keep every atomic span in each pass.
    edge = wholePanelEdge(edge, [...atoms, ...blocking]);
  }
  return strict;
}

/** Compensate for new clipping from a growing body while keeping its already visible top. */
export function railGrowthOffset(rail: Span, body: Span, expandedBottom: number): number {
  if (body.top < rail.top || body.top >= rail.bottom) return 0;
  const priorClipping = Math.max(0, body.bottom - rail.bottom);
  const expandedClipping = Math.max(0, expandedBottom - rail.bottom);
  return Math.max(0, Math.min(expandedClipping - priorClipping, body.top - rail.top));
}

// A vertical divider starts from the CSS heights the panels actually occupy. Folded panels and
// cell borders take space but do not share it, and a link target may temporarily take more room.

import type { PointerEvent as ReactPointerEvent } from "react";

import { dragShares } from "./fold.ts";
import { drawnFloor, drawnShares } from "./led.ts";

function stackDrag(
  stack: HTMLElement,
  sizes: number[],
  folded: (index: number) => boolean,
  [before, after]: [number, number],
) {
  const cells = Array.from(stack.children, (cell, index) => {
    const height = cell.getBoundingClientRect().height;
    if (folded(index)) return { height, border: 0, minimum: 0 };
    const style = getComputedStyle(cell);
    const border = Number.parseFloat(style.borderTopWidth) + Number.parseFloat(style.borderBottomWidth);
    const panel = cell.firstElementChild;
    const minimum = panel ? Number.parseFloat(getComputedStyle(panel).minHeight) : 0;
    return { height, border, minimum };
  });
  const height = cells.reduce((sum, cell) => sum + cell.height, 0);
  const heights = cells.map((cell) => cell.height - cell.border);
  const room = heights.reduce((sum, value, index) => (folded(index) ? sum : sum + value), 0);
  const open = sizes.reduce((sum, value, index) => (folded(index) ? sum : sum + value), 0);
  if (!(room > 0 && open > 0)) return null;

  const total = room / open;
  const start = drawnShares(sizes, heights, folded);
  const floor = drawnFloor(start[before], start[after]);
  const minimums: [number, number] = [cells[before].minimum, cells[after].minimum];

  return (pixels: number): { next: number[]; scrollRoom: number; moved: boolean } => {
    if (height > stack.clientHeight + 1) {
      const resized = dragOverflowingPanels([heights[before], heights[after]], minimums, pixels);
      const nextHeights = heights.with(before, resized[0]).with(after, resized[1]);
      const nextRoom = room + resized[0] - heights[before] + resized[1] - heights[after];
      return {
        next: drawnShares(sizes, nextHeights, folded),
        scrollRoom: nextRoom / open,
        moved: resized[0] !== heights[before],
      };
    }
    const [first, second] = dragShares([start[before], start[after]], pixels / total, [minimums[0] / total, minimums[1] / total], floor);
    return { next: start.with(before, first).with(after, second), scrollRoom: 0, moved: first !== start[before] };
  };
}

/** With no spare room below the divider, the preceding panel grows into extra scroll height. */
export function dragOverflowingPanels(
  [first, second]: [number, number],
  [firstMin, secondMin]: [number, number],
  pixels: number,
): [number, number] {
  const next = Math.max(firstMin, first + pixels);
  return [next, Math.max(secondMin, second - (next - first))];
}

type SplitDrag = {
  element: HTMLElement;
  axis: "row" | "column";
  sizes: number[];
  folded: (index: number) => boolean;
  pair: [number, number];
  event: ReactPointerEvent;
  update: (next: number[], scrollRoom: number) => void;
};

/**
 * Captures the divider's pointer and follows its moves through release or cancellation.
 * Calls `update` with the accepted sizes and any overflow capacity the stack must retain.
 */
export function startSplitDrag({ element, axis, sizes, folded, pair, event, update }: SplitDrag): void {
  const [before, after] = pair;
  const stack = axis === "column" ? stackDrag(element, sizes, folded, pair) : null;
  if (axis === "column" && !stack) return;
  const pointerId = event.pointerId;
  const divider = event.currentTarget;
  divider.setPointerCapture(pointerId);

  const open = sizes.reduce((sum, size, index) => (folded(index) ? sum : sum + size), 0);
  const total = element.getBoundingClientRect().width / (open || 1);
  const minShare = (index: number) => {
    const px = Number.parseFloat(getComputedStyle(element.children[index]).minWidth);
    return Number.isFinite(px) && total > 0 ? px / total : 0;
  };
  const minimums: [number, number] = stack ? [0, 0] : [minShare(before), minShare(after)];
  const origin = axis === "row" ? event.clientX : event.clientY;
  const listeners = new AbortController();
  // Folding animates the cells. During a drag, follow the pointer directly.
  element.classList.add("dragging");
  let moved = false;
  const move = (moveEvent: PointerEvent) => {
    if (moveEvent.pointerId !== pointerId) return;
    const pixels = (axis === "row" ? moveEvent.clientX : moveEvent.clientY) - origin;
    if (stack) {
      const resized = stack(pixels);
      if (!moved && !resized.moved) return;
      moved = true;
      update(resized.next, resized.scrollRoom);
      return;
    }
    const [first, second] = dragShares([sizes[before], sizes[after]], pixels / total, minimums);
    update(sizes.with(before, first).with(after, second), 0);
  };
  const stop = (stopEvent: PointerEvent) => {
    if (stopEvent.pointerId !== pointerId) return;
    element.classList.remove("dragging");
    listeners.abort();
  };
  window.addEventListener("pointermove", move, { signal: listeners.signal });
  window.addEventListener("pointerup", stop, { signal: listeners.signal });
  window.addEventListener("pointercancel", stop, { signal: listeners.signal });
}

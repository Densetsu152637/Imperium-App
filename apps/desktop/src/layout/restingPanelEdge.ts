import { useEffect, type RefObject } from "react";

import { railGrowthOffset, restingPanelEdge } from "./wholePanelEdge.ts";

type Piece = { box: DOMRect; owner: Element; whole: boolean };
const TRIM = "--panel-rest-trim";
const CONTROL = "button, input, textarea, select, a[href], summary, [role='button'], [role='checkbox'], [role='radio'], [role='switch'], [role='tab'], [role='combobox'], [role='textbox'], [role='slider'], [role='option'], [role^='menuitem']";

/** A fragment can intersect the body without being an independently readable descendant. */
function fragmentVisibility(rect: DOMRect, start: Element | null, body: HTMLElement, text: boolean): "whole" | "partial" | "outside" {
  if (rect.width < 2 || rect.height < 2) return "outside";
  let whole = true;
  for (let clip = start; clip; clip = clip === body ? null : clip.parentElement) {
    const style = getComputedStyle(clip);
    const clipsX = style.overflowX !== "visible";
    // The body's lower edge is being fitted. Only intermediate boxes constrain vertical visibility.
    const clipsY = clip !== body && style.overflowY !== "visible";
    if (!clipsX && !clipsY) continue;
    const box = clip.getBoundingClientRect();
    const left = box.left + clip.clientLeft;
    const top = box.top + clip.clientTop;
    const right = left + clip.clientWidth;
    const bottom = top + clip.clientHeight;
    if ((clipsX && (rect.right <= left || rect.left >= right)) || (clipsY && (rect.bottom <= top || rect.top >= bottom))) return "outside";
    if (clipsX && (rect.left < left - 1 || rect.right > right + 1) && (!text || style.textOverflow !== "ellipsis")) whole = false;
    if (clipsY && (rect.top < top - 1 || rect.bottom > bottom + 1)) whole = false;
  }
  return whole ? "whole" : "partial";
}

function contentSpans(body: HTMLElement, bottom: number): { atoms: Piece[]; borders: Piece[] } {
  const atoms: Piece[] = [];
  const borders: Piece[] = [];
  const shown = (element: Element) =>
    !element.closest(".visually-hidden, [hidden]") && getComputedStyle(element).visibility !== "hidden";
  const record = (pieces: Piece[], box: DOMRect, owner: Element, text = false) => {
    if (box.top >= bottom) return;
    const visibility = fragmentVisibility(box, text ? owner : owner.parentElement, body, text);
    if (visibility !== "outside") pieces.push({ box, owner, whole: visibility === "whole" });
  };

  for (const element of body.querySelectorAll("*")) {
    const rect = element.getBoundingClientRect();
    if (rect.top >= bottom || rect.height < 2 || !shown(element)) continue;
    const style = getComputedStyle(element);
    const edged = style.borderTopStyle !== "none" && Number.parseFloat(style.borderTopWidth) > 0 &&
      style.borderTopColor !== "rgba(0, 0, 0, 0)";
    if (element.matches(CONTROL)) record(atoms, rect, element);
    else if (edged) record(borders, rect, element);
  }

  const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const owner = node.parentElement;
    if (!owner || !node.textContent?.trim() || !shown(owner) || owner.closest(CONTROL)) continue;
    range.selectNodeContents(node);
    for (const rect of range.getClientRects()) record(atoms, rect, owner, true);
  }
  return { atoms, borders };
}

function fitRestingEdge(body: HTMLElement): void {
  if (body.matches(":focus-within")) return;
  const box = body.getBoundingClientRect();
  const top = box.top + body.clientTop;
  const style = getComputedStyle(body);
  const trim = Number.parseFloat(style.marginBottom) || 0;
  const height = body.clientHeight + trim;
  let next = 0;
  if (body.scrollTop <= 1 && height > 0 && body.scrollHeight > height + 1) {
    const bottom = top + height;
    const { atoms, borders } = contentSpans(body, bottom);
    const useful = atoms.filter((atom) => atom.whole);
    const boxes = borders.map(({ box, owner }) => ({
      top: box.top,
      bottom: box.bottom,
      contents: useful.filter((atom) => owner.contains(atom.owner)).map((atom) => atom.box),
    }));
    const edge = restingPanelEdge(top, bottom, atoms.map((atom) => atom.box), boxes, useful.map((atom) => atom.box));
    const padding = Number.parseFloat(style.paddingTop) + Number.parseFloat(style.paddingBottom);
    next = Math.min(Math.ceil(bottom - Math.max(edge, top)), Math.max(0, Math.floor(height - padding)));
  }
  if (next === trim) return;
  if (next > 0) body.style.setProperty(TRIM, `${next}px`);
  else body.style.removeProperty(TRIM);
}

/** Keep a growing body in view without moving parts of the rail that were already clipped. */
function releaseRestingEdge(body: HTMLElement, rail: HTMLElement): void {
  if (!body.style.getPropertyValue(TRIM)) return;
  const trim = Number.parseFloat(getComputedStyle(body).marginBottom);
  const before = trim > 0 ? body.getBoundingClientRect() : null;
  body.style.removeProperty(TRIM);
  if (!before) return;

  const top = rail.getBoundingClientRect().top + rail.clientTop;
  const offset = railGrowthOffset({ top, bottom: top + rail.clientHeight }, before, body.getBoundingClientRect().bottom);
  if (offset > 0) rail.scrollBy({ top: offset, behavior: "instant" });
}

/**
 * Fit a rail body's resting scroll viewport around complete lines and controls. Updates after
 * column or content size changes, and releases the trim when the body scrolls from the top.
 */
export function useRestingPanelEdge(ref: RefObject<HTMLDivElement | null>, enabled: boolean): void {
  useEffect(() => {
    const body = ref.current;
    const panel = body?.parentElement;
    const rail = panel?.closest<HTMLElement>(".split-column.rail");
    if (!enabled || !body || !panel || !rail) return;
    let frame = 0;
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (body.scrollTop > 1) releaseRestingEdge(body, rail);
        else fitRestingEdge(body);
      });
    };
    const resize = new ResizeObserver(schedule);
    const observeContent = () => {
      resize.disconnect();
      resize.observe(panel);
      for (const child of body.children) resize.observe(child);
      schedule();
    };
    const content = new MutationObserver(observeContent);
    content.observe(body, { childList: true, subtree: true, characterData: true });
    body.addEventListener("scroll", schedule, { passive: true });
    body.addEventListener("focusout", schedule);
    observeContent();
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      content.disconnect();
      body.removeEventListener("scroll", schedule);
      body.removeEventListener("focusout", schedule);
      body.style.removeProperty(TRIM);
    };
  }, [ref, enabled]);
}

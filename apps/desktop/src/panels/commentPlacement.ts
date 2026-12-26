const VIEWPORT_MARGIN = 8;
const SELECTION_GAP = 6;

type Bounds = Pick<DOMRectReadOnly, "top" | "right" | "bottom" | "left">;

const clamp = (value: number, min: number, max: number): number => Math.max(min, Math.min(value, max));

function viewportBounds(view: VisualViewport | null): Bounds {
  const left = view?.offsetLeft ?? 0;
  const top = view?.offsetTop ?? 0;
  return {
    left,
    top,
    right: left + (view?.width ?? document.documentElement.clientWidth),
    bottom: top + (view?.height ?? document.documentElement.clientHeight),
  };
}

/** Project the transcript's visible area into the viewport, including scrollable rails around it. */
function transcriptBounds(transcript: HTMLElement, viewport: Bounds): Bounds {
  const ancestors: HTMLElement[] = [];
  for (let element: HTMLElement | null = transcript; element && element !== document.body; element = element.parentElement) {
    ancestors.push(element);
  }

  let visible = viewport;
  for (const element of ancestors.reverse()) {
    const { overflowX, overflowY } = getComputedStyle(element);
    if (overflowX === "visible" && overflowY === "visible") continue;
    const rect = element.getBoundingClientRect();
    const left = rect.left + element.clientLeft;
    const top = rect.top + element.clientTop;
    visible = {
      left: overflowX === "visible" ? visible.left : clamp(left, visible.left, visible.right),
      right: overflowX === "visible" ? visible.right : clamp(left + element.clientWidth, visible.left, visible.right),
      top: overflowY === "visible" ? visible.top : clamp(top, visible.top, visible.bottom),
      bottom: overflowY === "visible" ? visible.bottom : clamp(top + element.clientHeight, visible.top, visible.bottom),
    };
  }
  return visible;
}

function placeComment(overlay: HTMLElement, range: Range, transcript: HTMLElement, viewport: Bounds): void {
  const visible = transcriptBounds(transcript, viewport);
  const rects = Array.from(range.getClientRects());
  const last = rects.findLast((rect) =>
    rect.right > visible.left && rect.left < visible.right && rect.bottom > visible.top && rect.top < visible.bottom,
  ) ?? rects.at(-1) ?? range.getBoundingClientRect();

  overlay.style.setProperty("max-width", `${Math.max(0, viewport.right - viewport.left - 2 * VIEWPORT_MARGIN)}px`);
  const { width, height } = overlay.getBoundingClientRect();
  const minTop = viewport.top + VIEWPORT_MARGIN;
  const maxTop = viewport.bottom - VIEWPORT_MARGIN - height;
  const minLeft = viewport.left + VIEWPORT_MARGIN;
  const maxLeft = viewport.right - VIEWPORT_MARGIN - width;
  const below = clamp(last.bottom, visible.top, visible.bottom) + SELECTION_GAP;
  const above = clamp(last.top, visible.top, visible.bottom) - SELECTION_GAP - height;
  // When a valid selection is below the visible transcript, keep the action on the visible side.
  const top = below <= maxTop && (last.top < visible.bottom || above < minTop) ? below : above;
  const left = clamp(last.right, visible.left, visible.right);
  overlay.style.setProperty("top", `${clamp(top, minTop, maxTop)}px`);
  overlay.style.setProperty("left", `${clamp(left, minLeft, maxLeft)}px`);
}

/** Whether a portal can accept interaction on behalf of its owning transcript. */
export function canUseCommentTranscript(transcript: HTMLElement | null): transcript is HTMLElement {
  return transcript !== null
    && transcript.isConnected
    && transcript.closest("[hidden], [inert]") === null
    && transcript.getClientRects().length > 0
    && getComputedStyle(transcript).visibility === "visible";
}

/** Mirrors the visibility and inert state of the transcript and its pane ancestors. */
export function observeCommentAvailability(transcript: HTMLElement, onChange: (available: boolean) => void): () => void {
  const update = () => onChange(canUseCommentTranscript(transcript));
  const mutations = new MutationObserver(update);
  for (let element: HTMLElement | null = transcript; element; element = element.parentElement) {
    mutations.observe(element, { attributes: true, attributeFilter: ["hidden", "inert", "class", "style"] });
  }
  window.addEventListener("resize", update);
  update();
  return () => {
    mutations.disconnect();
    window.removeEventListener("resize", update);
  };
}

/** Places a mounted Comment control and follows layout changes while that selection is active. */
export function observeCommentPosition(
  overlay: HTMLElement,
  range: Range,
  transcript: HTMLElement,
  message: Element,
): () => void {
  const viewport = window.visualViewport;
  let frame: number | null = null;
  const place = () => placeComment(overlay, range, transcript, viewportBounds(viewport));
  const schedule = () => {
    if (frame !== null) return;
    frame = window.requestAnimationFrame(() => {
      frame = null;
      place();
    });
  };

  place();
  const sizes = new ResizeObserver(schedule);
  sizes.observe(overlay);
  sizes.observe(transcript);
  sizes.observe(message);
  window.addEventListener("resize", schedule);
  window.addEventListener("scroll", schedule, true);
  window.addEventListener("animationend", schedule, true);
  window.addEventListener("transitionend", schedule, true);
  viewport?.addEventListener("resize", schedule);
  viewport?.addEventListener("scroll", schedule);
  return () => {
    if (frame !== null) window.cancelAnimationFrame(frame);
    sizes.disconnect();
    window.removeEventListener("resize", schedule);
    window.removeEventListener("scroll", schedule, true);
    window.removeEventListener("animationend", schedule, true);
    window.removeEventListener("transitionend", schedule, true);
    viewport?.removeEventListener("resize", schedule);
    viewport?.removeEventListener("scroll", schedule);
  };
}

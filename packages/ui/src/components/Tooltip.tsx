// A tooltip for one element (usually an icon button). It appears after the pointer rests on the element
// for 400 ms, and at once when the element takes keyboard focus; it goes on leaving, on a press and on
// Escape (which does not stop the key, so an open dialog still sees it). A scroll anywhere (a
// preview keeping its source in step, a lazy image settling) moves it with its element, and hides it
// only once the element has left the window or been scrolled out of a panel or pane that clips it,
// so a scroll the user did not make cannot take it away and a hidden element keeps no tooltip. It is `role="tooltip"`, linked
// with aria-describedby while it shows, and positioned by shared/floating.ts. It holds text only and
// never takes the pointer (`pointer-events: none`), so a press on what it covers reaches that and
// closes it. It still stays while the pointer is over it (WCAG 1.4.13): the pointer's place is
// compared with its box. That same check hides it when the pointer is found away from both with no
// leave event (the element moved or was replaced under a resting pointer), unless keyboard focus
// holds it. One tooltip shows at a time. The element is the only child: the wrapper adds no box.

import { cloneElement, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactElement, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { anchorVisible, placeTooltip, type Clip } from "../floating.ts";

/** The boxes of the ancestors that clip `element` (overflow other than visible), nearest first. */
function clippingAncestors(element: Element): Clip[] {
  const clips: Clip[] = [];
  for (let parent = element.parentElement; parent && parent !== document.body; parent = parent.parentElement) {
    const style = getComputedStyle(parent);
    if (/auto|scroll|hidden|clip/.test(`${style.overflowX} ${style.overflowY}`)) clips.push(parent.getBoundingClientRect());
  }
  return clips;
}

/** How long the pointer rests on an element before its tooltip shows. */
const HOVER_DELAY_MS = 400;
/** The grace period for moving from the element onto its tooltip. */
const LEAVE_DELAY_MS = 120;

/** Hides the tooltip that shows now: opening one closes the other. */
const shown: { hide: (() => void) | null } = { hide: null };

export function Tooltip({
  text,
  describe = true,
  tapToShow = false,
  children,
}: {
  text: ReactNode;
  /** Link the tooltip to the element with aria-describedby. Off when the text only repeats the element's accessible name. */
  describe?: boolean;
  /**
   * A tap with a finger shows it (and a tap anywhere else hides it): for static text such as a
   * badge, which a touch screen otherwise has no way to reach. Off for controls, where a tap acts.
   */
  tapToShow?: boolean;
  /** The one element the tooltip is for. */
  children: ReactElement<{ "aria-describedby"?: string }>;
}) {
  const id = useId();
  const [wanted, setOpen] = useState(false);
  // With no text there is nothing to show, and nothing may close another tooltip.
  const open = wanted && text !== undefined && text !== null && text !== false && text !== "";
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null);
  const anchor = useRef<HTMLSpanElement>(null);
  const bubble = useRef<HTMLDivElement>(null);
  const timer = useRef<number>(0);

  const clear = () => {
    window.clearTimeout(timer.current);
    timer.current = 0;
  };
  const hide = useCallback(() => {
    window.clearTimeout(timer.current);
    timer.current = 0;
    setOpen(false);
    setPosition(null);
  }, []);
  const showAfter = (ms: number) => {
    clear();
    timer.current = window.setTimeout(() => setOpen(true), ms);
  };
  const hideAfter = (ms: number) => {
    clear();
    timer.current = window.setTimeout(hide, ms);
  };

  useEffect(() => clear, []);

  /** Places the tooltip by its element; false when the element is out of the window (nothing to point at). */
  const place = useCallback((): boolean => {
    const target = anchor.current?.firstElementChild;
    const box = bubble.current;
    if (!target || !box) return true;
    const rect = target.getBoundingClientRect();
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    if (!anchorVisible(rect, clippingAncestors(target), viewport)) return false;
    const placed = placeTooltip(rect, box.getBoundingClientRect(), viewport);
    setPosition((current) => (current && current.left === placed.left && current.top === placed.top ? current : { left: placed.left, top: placed.top }));
    return true;
  }, []);

  // Measure the tooltip once it is in the document, then place it; until then it is invisible.
  useLayoutEffect(() => {
    if (open) place();
  }, [open, text, place]);

  useEffect(() => {
    if (!open) return;
    // Wanted also under a resting pointer: the control seen through a tooltip opens its own after its delay, or the pointer on row 2 would keep row 1's details.
    if (shown.hide !== hide) shown.hide?.();
    shown.hide = hide;
    const onKey = (event: KeyboardEvent) => event.key === "Escape" && hide();
    document.addEventListener("keydown", onKey, true);
    // A scroll moves the tooltip with its element; it goes once the element has scrolled out of the window.
    const onScroll = () => !place() && hide();
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", hide);
    // A press elsewhere hides it, on what it covers too: the tooltip itself is never the target.
    const onOutside = (event: PointerEvent) => !anchor.current?.contains(event.target as Node) && hide();
    document.addEventListener("pointerdown", onOutside, true);
    // The pointer over the element or over the tooltip's box keeps it; found anywhere else it goes
    // after the grace period, whether or not a leave event said so. Keyboard focus keeps it.
    const onMove = (event: PointerEvent) => {
      if (event.pointerType === "touch") return;
      const box = bubble.current?.getBoundingClientRect();
      const over = box !== undefined && event.clientX >= box.left && event.clientX <= box.right && event.clientY >= box.top && event.clientY <= box.bottom;
      if (over || anchor.current?.contains(event.target as Node)) {
        window.clearTimeout(timer.current);
        timer.current = 0;
      } else if (timer.current === 0 && !anchor.current?.querySelector(":focus-visible")) {
        timer.current = window.setTimeout(hide, LEAVE_DELAY_MS);
      }
    };
    document.addEventListener("pointermove", onMove, true);
    return () => {
      if (shown.hide === hide) shown.hide = null;
      document.removeEventListener("pointermove", onMove, true);
      document.removeEventListener("pointerdown", onOutside, true);
      document.removeEventListener("keydown", onKey, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", hide);
    };
  }, [open, hide, place, tapToShow]);

  const described = open && describe ? [children.props["aria-describedby"], id].filter(Boolean).join(" ") : children.props["aria-describedby"];

  return (
    <>
      <span
        ref={anchor}
        className="tooltip-anchor"
        onPointerEnter={(event) => event.pointerType !== "touch" && showAfter(HOVER_DELAY_MS)}
        onPointerLeave={() => hideAfter(LEAVE_DELAY_MS)}
        onPointerDown={(event) => (tapToShow && event.pointerType === "touch" ? (clear(), setOpen(!wanted)) : hide())}
        // Focus from the keyboard shows it at once; focus from a click does not.
        // An element inside with a tooltip of its own keeps the focus to itself.
        onFocus={(event) => event.target instanceof Element && event.target.closest(".tooltip-anchor") === event.currentTarget && event.target.matches(":focus-visible") && (clear(), setOpen(true))}
        onBlur={hide}
      >
        {cloneElement(children, { "aria-describedby": described })}
      </span>
      {open &&
        createPortal(
          <div
            ref={bubble}
            id={id}
            role="tooltip"
            className="tooltip"
            style={position ? { left: position.left, top: position.top } : { left: 0, top: 0, visibility: "hidden" }}
          >
            {text}
          </div>,
          document.body,
        )}
    </>
  );
}

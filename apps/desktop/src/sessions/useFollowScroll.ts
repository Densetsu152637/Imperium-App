// Follows a scrolling transcript as an agent writes, with free scroll. The
// session panel and the subagent view share it; the rules are in `follow.ts`.
//
// - While following, any growth (new entries, streamed text, a tool group opening, Markdown
//   re-rendering) keeps the view pinned to the bottom.
// - A scroll up by wheel, key, touch, or the scroll bar stops following at once, even mid-stream,
//   and growth no longer moves the view (the browser's scroll anchoring keeps the reader's place).
//   A gesture that cannot move the transcript (it is short, or a scrolling area inside it takes the
//   gesture) changes nothing.
// - Scrolling back down to within `FOLLOW_THRESHOLD` of the bottom, `jump()`, or `resume()` (a sent
//   message) follows again.

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

import {
  FOLLOWING,
  atBottom,
  keyScrollsUp,
  nextFollow,
  touchScrollsUp,
  unseenCount,
  wheelScrollsUp,
  type FollowEvent,
  type FollowState,
  type ScrollMetrics,
} from "@imperium/client";
import { readingRow, showRow, type ReadingRow } from "./readingRow";

type Options = {
  /** Transcript items shown, for the count of new ones since following stopped. */
  count: number;
  /** Changes whenever new output arrives (an entry or streamed text). */
  activity: string | number;
  /** The *Follow new output* setting: off, the view never follows on its own. */
  enabled: boolean;
  /** Another transcript (session or subagent): follow it from its end. */
  resetKey: string;
  /**
   * Keeps the reader's place when this view closes and opens it there again for the same
   * `resetKey`: the session's transcript, which a subagent's view takes the place of. The row read
   * is held there while the layout settles, until the person scrolls.
   */
  keepPlace?: boolean;
};

/** The place the last closed `keepPlace` view was scrolled to, if it was not following. */
const kept: { place: { key: string; state: FollowState; scrollTop: number; row: ReadingRow | null } | null } = { place: null };

const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);

export type FollowScroll = {
  /** Goes on the scrolling element. */
  ref: RefObject<HTMLDivElement | null>;
  /** Whether the Jump to latest button shows. */
  showJump: boolean;
  /** Items added since following stopped. */
  unseen: number;
  /** Whether output arrived since following stopped. */
  fresh: boolean;
  /** Scrolls to the end and follows again. */
  jump: () => void;
  /** Follows again from the next render (a sent message). */
  resume: () => void;
  /** Stops following before a programmatic scroll away from the end (a search hit). */
  release: () => void;
};

const metricsOf = (element: HTMLElement): ScrollMetrics => ({
  scrollTop: element.scrollTop,
  scrollHeight: element.scrollHeight,
  clientHeight: element.clientHeight,
});

const isEditable = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable || target.closest("input, textarea, select, [role=listbox], [role=menu]") !== null);

/**
 * Whether an upward gesture on `target` moves the transcript: the transcript has somewhere to go
 * (`lastTop` covers a browser that already scrolled before the listener ran), and no scrolling area
 * between the two takes the gesture.
 */
function movesUp(transcript: HTMLElement, target: EventTarget | null, lastTop: number): boolean {
  if (Math.max(transcript.scrollTop, lastTop) <= 0) return false;
  let node = target instanceof Element ? target : null;
  for (; node && node !== transcript; node = node.parentElement) {
    if (node.scrollHeight <= node.clientHeight) continue;
    const style = getComputedStyle(node);
    if (!/auto|scroll/.test(style.overflowY)) continue;
    if (node.scrollTop > 0 || style.overscrollBehaviorY !== "auto") return false;
  }
  return true;
}

export function useFollowScroll({ count, activity, enabled, resetKey, keepPlace = false }: Options): FollowScroll {
  const ref = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<FollowState>(FOLLOWING);
  const [bottom, setBottom] = useState(true);
  // Event handlers and observers read the latest values without re-subscribing.
  const follow = useRef(state);
  const live = useRef({ count, enabled });
  live.current = { count, enabled };
  // The position last seen, which the next scroll is compared with.
  const last = useRef<ScrollMetrics>({ scrollTop: 0, scrollHeight: 0, clientHeight: 0 });
  const dragging = useRef(false);
  // The row of a restored place, held until the person scrolls.
  const held = useRef<ReadingRow | null>(null);

  const dispatch = useCallback((event: FollowEvent) => {
    const next = nextFollow(follow.current, event);
    if (next === follow.current) return;
    follow.current = next;
    setState(next);
  }, []);

  const pinned = () => live.current.enabled && follow.current.following && !dragging.current;

  const snap = useCallback(() => {
    const element = ref.current;
    if (!element) return;
    element.scrollTop = element.scrollHeight;
    last.current = metricsOf(element);
    setBottom(true);
  }, []);

  const settle = useCallback(() => {
    const element = ref.current;
    if (!element) return;
    if (pinned()) {
      held.current = null;
      snap();
      return;
    }
    if (held.current && !dragging.current) {
      if (showRow(element, held.current)) last.current = metricsOf(element);
    }
    const metrics = metricsOf(element);
    // Growth without a scroll is the new baseline. A moved view still has its scroll event to come.
    if (metrics.scrollTop === last.current.scrollTop) last.current = metrics;
    setBottom(atBottom(metrics));
  }, [snap]);

  // Another transcript starts followed, at its end, unless its place was kept.
  useLayoutEffect(() => {
    const element = ref.current;
    const place = keepPlace && kept.place?.key === resetKey ? kept.place : null;
    if (keepPlace) kept.place = null;
    held.current = place?.row ?? null;
    if (element && place) {
      follow.current = place.state;
      setState(place.state);
      element.scrollTop = place.scrollTop;
      if (place.row) showRow(element, place.row);
      last.current = metricsOf(element);
      setBottom(atBottom(last.current));
    } else {
      dispatch({ type: "resume" });
      snap();
    }
    return () => {
      // With *Follow new output* off the view stays where it is though nothing stopped following.
      const stayed = () => !follow.current.following || (!live.current.enabled && element !== null && !atBottom(metricsOf(element)));
      if (keepPlace && element && stayed()) {
        kept.place = { key: resetKey, state: follow.current, scrollTop: element.scrollTop, row: readingRow(element) };
      }
    };
  }, [resetKey, keepPlace, dispatch, snap]);

  // When the items, the output, the setting or the follow state change: pinned views stay at the
  // end; others keep their place. Growth without a render is the size observer's (below).
  useLayoutEffect(settle, [settle, count, activity, enabled, state]);

  // New output while not following lights the button's marker.
  const lastActivity = useRef(activity);
  useLayoutEffect(() => {
    if (lastActivity.current === activity) return;
    lastActivity.current = activity;
    dispatch({ type: "output" });
  }, [activity, dispatch]);

  useEffect(() => {
    const element = ref.current;
    if (!element) return;
    const up = (target: EventTarget | null) => {
      if (movesUp(element, target, last.current.scrollTop)) dispatch({ type: "up", count: live.current.count });
    };

    const onScroll = () => {
      const metrics = metricsOf(element);
      const { count } = live.current;
      // Moved while nothing changed size: not the layout settling, so the reader's own.
      const { scrollTop, scrollHeight, clientHeight } = last.current;
      if (metrics.scrollTop !== scrollTop && metrics.scrollHeight === scrollHeight && metrics.clientHeight === clientHeight) held.current = null;
      dispatch({ type: "scrolled", metrics, previous: last.current, count, held: dragging.current });
      last.current = metrics;
      setBottom(atBottom(metrics));
    };
    const letGo = () => {
      held.current = null;
    };
    const onWheel = (event: WheelEvent) => {
      letGo();
      if (!event.ctrlKey && wheelScrollsUp(event.deltaY)) up(event.target);
    };
    const onKey = (event: KeyboardEvent) => {
      if (!isEditable(event.target) && SCROLL_KEYS.has(event.key)) letGo();
      if (!isEditable(event.target) && keyScrollsUp(event.key, event.shiftKey)) up(event.target);
    };
    let touchY: number | null = null;
    const onTouchStart = (event: TouchEvent) => {
      touchY = event.touches[0]?.clientY ?? null;
    };
    const onTouchMove = (event: TouchEvent) => {
      letGo();
      const y = event.touches[0]?.clientY;
      if (touchY !== null && y !== undefined && touchScrollsUp(touchY, y)) up(event.target);
    };
    // A press on the element itself (not its content) is on the scroll bar or the padding: while
    // it is held the view is not pinned, so a drag up is not pulled back down.
    const onPointerDown = (event: PointerEvent) => {
      if (event.target !== element) return;
      letGo();
      dragging.current = true;
    };
    const onPointerUp = () => {
      if (!dragging.current) return;
      // The release can come before the last move's scroll event: look before letting go.
      onScroll();
      dragging.current = false;
      settle();
    };

    element.addEventListener("scroll", onScroll, { passive: true });
    element.addEventListener("wheel", onWheel, { passive: true });
    element.addEventListener("keydown", onKey);
    element.addEventListener("touchstart", onTouchStart, { passive: true });
    element.addEventListener("touchmove", onTouchMove, { passive: true });
    element.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);

    // Growth that does not re-render this component (a tool group opening, Markdown settling,
    // images loading) is seen by watching each item's size.
    const sizes = new ResizeObserver(settle);
    const watch = () => {
      sizes.disconnect();
      sizes.observe(element);
      for (const child of Array.from(element.children)) sizes.observe(child);
    };
    const children = new MutationObserver(watch);
    children.observe(element, { childList: true });
    watch();

    return () => {
      element.removeEventListener("scroll", onScroll);
      element.removeEventListener("wheel", onWheel);
      element.removeEventListener("keydown", onKey);
      element.removeEventListener("touchstart", onTouchStart);
      element.removeEventListener("touchmove", onTouchMove);
      element.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
      sizes.disconnect();
      children.disconnect();
    };
  }, [dispatch, settle]);

  const jump = useCallback(() => {
    held.current = null;
    dispatch({ type: "resume" });
    snap();
  }, [dispatch, snap]);
  const resume = useCallback(() => {
    held.current = null;
    dispatch({ type: "resume" });
  }, [dispatch]);
  const release = useCallback(() => {
    held.current = null;
    dispatch({ type: "up", count: live.current.count });
  }, [dispatch]);

  const following = enabled && state.following;
  return {
    ref,
    showJump: !following && !bottom,
    unseen: unseenCount(state, count),
    fresh: state.fresh,
    jump,
    resume,
    release,
  };
}

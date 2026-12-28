// What a view inside the Extensions window gives the window: its notices and toolbar (drawn under
// the window's tabs) and its own keys.

import { useEffect, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";

export interface ExtensionSlot {
  /** Where the view's notices and toolbar go; null until the window has drawn it. */
  notices: HTMLElement | null;
  /** The view's keys (Escape steps back inside it before the window closes). */
  keys: RefObject<((event: KeyboardEvent) => void) | null>;
}

export function InExtensions({ slot, notice, onKeyDown, children }: { slot: ExtensionSlot; notice: ReactNode; onKeyDown: (event: KeyboardEvent) => void; children: ReactNode }) {
  const { keys } = slot;
  useEffect(() => {
    keys.current = onKeyDown;
    return () => {
      keys.current = null;
    };
  });
  return (
    <>
      {slot.notices && createPortal(notice, slot.notices)}
      {children}
    </>
  );
}

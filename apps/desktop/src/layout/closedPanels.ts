// Built-in panels that start closed (the Files panel): a layout saved before such a panel existed
// has it shut once, so an update does not open a new panel on everyone. After that, opening it is
// the user's choice and is kept. Pure (test/filesView.test.ts).

import { DEFAULT_CLOSED, type Overrides } from "./shapes.ts";

/** The parts of a saved layout the rule reads and writes. */
export type Closable = { hidden: string[]; introduced: string[]; overrides: Overrides };

/** Panels that can be restored in the main window, including panels contributed by enabled mods. */
export function restorablePanels<T extends { id: string }>(panels: T[], hidden: string[], detached: Record<string, unknown>): T[] {
  const hiddenIds = new Set(hidden);
  return panels.filter((panel) => hiddenIds.has(panel.id) && !detached[panel.id]);
}

/**
 * `layout` with each panel that starts closed shut once, in the global layout and in every
 * environment's own. Null when every such panel has been met already.
 */
export function introduceClosed<L extends Closable>(layout: L): L | null {
  const fresh = DEFAULT_CLOSED.filter((id) => !layout.introduced.includes(id));
  if (fresh.length === 0) return null;
  const close = (hidden: string[]) => [...hidden, ...fresh.filter((id) => !hidden.includes(id))];
  const overrides = Object.fromEntries(Object.entries(layout.overrides).map(([id, shape]) => [id, { ...shape, hidden: close(shape.hidden) }]));
  return { ...layout, hidden: close(layout.hidden), overrides, introduced: [...layout.introduced, ...fresh] };
}

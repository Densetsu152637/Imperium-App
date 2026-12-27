// The workspace as the user left it: which panels sit in which columns, panel sizes, which panels are closed, and the selected
// environment and session. Kept in the local `layout` document (store.ts), so
// the window reopens the same way after a restart, an update, or a reinstall.

import { getDoc, setDoc, subscribeDoc } from "../shared/store.ts";
import type { Arrangement } from "./arrangement.ts";
import type { Modules } from "./placement.ts";
import { layoutWithoutRemoved } from "./removedPanels.ts";
import { introduceClosed } from "./closedPanels.ts";
import { DEFAULT_CLOSED, readModules, sanitizeOverrides, type Overrides } from "./shapes.ts";
import { cell } from "../shared/cell.ts";

export type Layout = {
  /** Proportions per split, by key ("columns", "stack.left", ...). */
  sizes: Record<string, number[]>;
  /** Extra viewport capacity recorded by drags on overflowing stacks, in CSS pixels per full share. */
  stackScrollRooms?: Record<string, number>;
  /** Which panels sit in which columns, as the panel editor left them; null for the default. */
  arrangement: Arrangement | null;
  /** Panels the user closed. */
  hidden: string[];
  /** Panels that start closed and have been closed once here: after that, opening one is the user's choice (`introduceClosed`). */
  introduced: string[];
  /** Module panels placed inside other panels, by host (placement.ts). */
  modules: Modules;
  /** Environments' own arrangement, closed panels and modules, by environment id; they fall back to the global ones (shapes.ts). */
  overrides: Overrides;
  /** Stacked panels folded to their header; the others in the column take their room. */
  collapsed: string[];
  /** The selected environment's id: new sessions start there. */
  environment: string | null;
  session: string | null;
  /** The ids of the projects folded shut in the Projects panel. */
  collapsedProjects: string[];
  /** How sessions are ordered inside a project; "environment" is from before the merged list and reads as "recent". */
  sessionSort: "recent" | "environment" | "status";
  /** Before environments: the selected project folder, read once to pick its environment. */
  project: string | null;
  /** Before environments: folders opened here, each moved into an environment of its own. */
  folders: string[];
  /** Set once the folders above have become environments. */
  environmentsMigrated: boolean;
  /** Panels in their own windows, by panel id. */
  detached: Record<string, DetachedPanel>;
  /** Command palette commands by id, most recently run first. */
  recentCommands: string[];
};

export type DetachedPanel = {
  /** Whether the window stays above other windows. */
  pinned: boolean;
  /** Where the window was last left, in logical pixels. */
  bounds?: { x: number; y: number; width: number; height: number };
};

const EMPTY: Layout = {
  sizes: {},
  arrangement: null,
  hidden: [...DEFAULT_CLOSED],
  introduced: [...DEFAULT_CLOSED],
  modules: {},
  overrides: {},
  collapsed: [],
  environment: null,
  session: null,
  collapsedProjects: [],
  sessionSort: "recent",
  project: null,
  folders: [],
  environmentsMigrated: false,
  detached: {},
  recentCommands: [],
};

const LEGACY_PREFIX = "imperium.layout.";

const layout = cell<Layout | null>(null);

/** The saved document with the newer fields made sound: a damaged one falls back to its default. */
function read(saved: Partial<Layout> | undefined): Layout {
  return { ...EMPTY, ...saved, introduced: Array.isArray(saved?.introduced) ? saved.introduced : saved ? [] : [...DEFAULT_CLOSED], modules: readModules(saved?.modules, false) ?? {}, overrides: sanitizeOverrides(saved?.overrides) };
}

/** Split sizes that used to be kept per key in local storage, taken out of it (what could be read before any failure). */
function takeLegacySizes(): Record<string, number[]> {
  const sizes: Record<string, number[]> = {};
  try {
    for (const key of Object.keys(localStorage)) {
      if (!key.startsWith(LEGACY_PREFIX)) continue;
      const saved = JSON.parse(localStorage.getItem(key) ?? "null") as number[] | null;
      if (Array.isArray(saved)) sizes[key.slice(LEGACY_PREFIX.length)] = saved;
      localStorage.removeItem(key);
    }
  } catch {
    // Nothing to bring over.
  }
  return sizes;
}

/** Reads the saved layout, settling it once: removed panels forgotten, closed-by-default panels introduced, legacy sizes brought over. */
function load(): Layout {
  const saved = getDoc<Partial<Layout>>("layout");
  const fresh = read(saved);
  // Built-in panels that are gone (removedPanels.ts) are forgotten, once, wherever they were.
  const current = layoutWithoutRemoved(fresh);
  if (current) setDoc("layout", current);
  const kept = current ?? fresh;
  // A saved layout meets the panels that start closed once; a new one already has them closed.
  const introduced = saved ? introduceClosed(kept) : null;
  if (introduced) setDoc("layout", introduced);
  const settled = introduced ?? kept;
  if (saved) return settled;
  // Split sizes used to be kept per key in local storage; bring them over once.
  const brought = { ...settled, sizes: { ...settled.sizes, ...takeLegacySizes() } };
  setDoc("layout", brought);
  return brought;
}

export function getLayout(): Layout {
  const cached = layout.get();
  if (cached) return cached;
  const loaded = load();
  layout.set(loaded);
  return loaded;
}

// Only the main window writes the layout; the others read the copy it broadcasts.
subscribeDoc("layout", () => {
  layout.set(read(getDoc<Partial<Layout>>("layout")));
});

export function updateLayout(patch: Partial<Layout>): void {
  const next = { ...getLayout(), ...patch };
  layout.set(next);
  setDoc("layout", next);
}

/**
 * Forgets the arrangement, sizes, closed and collapsed panels, modules, and detached windows (back
 * to the defaults); the selection, folders and environments' own layouts stay. `keep` replaces
 * what the reset writes for some fields, for the caller that resets an environment's layout
 * instead of the global one.
 */
export function resetLayout(keep: Partial<Layout> = {}): void {
  updateLayout({ sizes: {}, stackScrollRooms: {}, arrangement: null, hidden: [...DEFAULT_CLOSED], modules: {}, collapsed: [], detached: {}, ...keep });
}

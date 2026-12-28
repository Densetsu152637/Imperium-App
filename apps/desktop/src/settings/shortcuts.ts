// The declarative shortcut registry: every rebindable keyboard shortcut, its default, and the
// pure logic around it (parsing, matching, conflict detection, sanitising what is saved). Kept
// free of React so node's test runner can import it. A chord is written "Mod+Shift+K": Mod is
// Ctrl, or Cmd on macOS; the last part is the key. Settings keep only the bindings the user
// changed, so a later version's changed default reaches everyone who has not rebound that action.

import { cell } from "../shared/cell.ts";

export type ShortcutId =
  | "palette.toggle"
  | "settings.toggle"
  | "session.stop"
  | "voice.stopSpeaking"
  | "session.next"
  | "session.previous"
  | "transcript.cycle"
  | "panel.projects.toggle"
  | "panel.review.toggle"
  | "panel.models.toggle"
  | "panel.usage.toggle"
  | "panel.files.toggle"
  | "panel.terminal.toggle"
  | "terminal.leave"
  | "panel.approvals.focus"
  | "panel.agents.toggle"
  | "panel.telemetry.toggle"
  | "panel.resources.toggle"
  | "panel.worktrees.toggle"
  | "panel.schedules.toggle"
  | "panel.preview.toggle"
  | "panel.browser.toggle"
  | "editor.save";

/**
 * The panel each panel shortcut is for, by the panel's id: every built-in panel has one. Each
 * shows or hides its panel, except Approvals, a safety panel that is never hidden by a key: its
 * shortcut shows it and moves focus to the first request waiting.
 */
export const PANEL_SHORTCUTS: Readonly<Record<string, ShortcutId>> = {
  "project-list": "panel.projects.toggle",
  approvals: "panel.approvals.focus",
  agents: "panel.agents.toggle",
  review: "panel.review.toggle",
  models: "panel.models.toggle",
  telemetry: "panel.telemetry.toggle",
  resources: "panel.resources.toggle",
  usage: "panel.usage.toggle",
  worktrees: "panel.worktrees.toggle",
  schedules: "panel.schedules.toggle",
  preview: "panel.preview.toggle",
  browser: "panel.browser.toggle",
  files: "panel.files.toggle",
  terminal: "panel.terminal.toggle",
};

export type ShortcutAction = {
  id: ShortcutId;
  label: string;
  description: string;
  /** The binding until the user changes it. */
  default: string;
};

export const SHORTCUT_ACTIONS: readonly ShortcutAction[] = [
  { id: "palette.toggle", label: "Command palette", description: "Open or close the command palette, in the main window and panel windows.", default: "Mod+K" },
  { id: "settings.toggle", label: "Settings", description: "Open or close Settings.", default: "Mod+," },
  { id: "session.stop", label: "Stop or resume session", description: "Stop the running session, or resume a stopped one.", default: "Mod+." },
  { id: "session.next", label: "Next session", description: "Switch to the next open session in the list (archived ones are skipped).", default: "Mod+PageDown" },
  { id: "session.previous", label: "Previous session", description: "Switch to the previous open session in the list.", default: "Mod+PageUp" },
  { id: "transcript.cycle", label: "Session output level", description: "Show more or less of the agent's work in this session: Summary, Normal, Thinking, Verbose.", default: "Mod+O" },
  { id: "panel.projects.toggle", label: "Projects panel", description: "Show or hide the Projects panel.", default: "Mod+Shift+E" },
  { id: "panel.review.toggle", label: "Review panel", description: "Show or hide the Review panel.", default: "Mod+Shift+D" },
  { id: "panel.models.toggle", label: "Models panel", description: "Show or hide the Models panel.", default: "Mod+Shift+M" },
  { id: "panel.usage.toggle", label: "Usage panel", description: "Show or hide the Usage panel.", default: "Mod+Shift+U" },
  { id: "panel.files.toggle", label: "Toggle files", description: "Show or hide the Files panel.", default: "Mod+Shift+F" },
  { id: "panel.terminal.toggle", label: "Toggle terminal", description: "Show or hide the Terminal panel.", default: "Mod+`" },
  { id: "terminal.leave", label: "Leave terminal", description: "In a terminal, move the keyboard to the next panel; every other key goes to the shell.", default: "F6" },
  { id: "panel.approvals.focus", label: "Approvals", description: "Go to the first approval waiting for your answer, showing the Approvals panel.", default: "Mod+Shift+A" },
  { id: "panel.agents.toggle", label: "Agents panel", description: "Show or hide the Agents panel (G for aGents).", default: "Mod+Shift+G" },
  { id: "panel.telemetry.toggle", label: "Telemetry panel", description: "Show or hide the Telemetry panel (L for teLemetry).", default: "Mod+Shift+L" },
  { id: "panel.resources.toggle", label: "Resources panel", description: "Show or hide the Resources panel (H for hardware).", default: "Mod+Shift+H" },
  { id: "panel.worktrees.toggle", label: "Worktrees panel", description: "Show or hide the Worktrees panel.", default: "Mod+Shift+K" },
  { id: "panel.schedules.toggle", label: "Schedules panel", description: "Show or hide the Schedules panel.", default: "Mod+Shift+S" },
  { id: "panel.preview.toggle", label: "Preview panel", description: "Show or hide the Preview panel.", default: "Mod+Shift+Y" },
  { id: "panel.browser.toggle", label: "Browser panel", description: "Show or hide the Browser panel.", default: "Mod+Shift+B" },
  { id: "voice.stopSpeaking", label: "Stop reading aloud", description: "Stop the reply being read aloud. Esc does the same while one plays.", default: "Mod+Shift+." },
  { id: "editor.save", label: "Save file", description: "In the Files panel editor, save the open file.", default: "Mod+S" },
];

/** What the user changed, by action; an action without an entry uses its default. */
export type ShortcutOverrides = Partial<Record<ShortcutId, string>>;

/**
 * Chords that mean something fixed and cannot be given to an action: sending a message. The
 * push-to-talk key is reserved too, but it is a setting, so callers pass it in.
 */
export const RESERVED_CHORDS: readonly string[] = [
  "Mod+Enter",
  "Mod+Shift+Enter",
  // Editing chords every text box relies on.
  "Mod+C",
  "Mod+V",
  "Mod+X",
  "Mod+A",
  "Mod+Z",
  "Mod+Y",
  "Mod+Backspace",
  "Mod+Delete",
  "Mod+Shift+Z",
  "Mod+Left",
  "Mod+Right",
];

/** What a reserved chord is kept for, for the message when one is refused. */
const reservedUse = (chord: string, extra: readonly string[]): string =>
  extra.some((e) => normalizeChord(e) === normalizeChord(chord))
    ? "push-to-talk"
    : chord.endsWith("Enter")
      ? "sending a message"
      : "text editing";

const capturing = cell(false);
/** Set while Settings waits for a new binding, so no shortcut handler runs for that keypress. */
export const setCapturing = (on: boolean): void => {
  capturing.set(on);
};
export const isCapturing = (): boolean => capturing.get();

export type Chord = { mod: boolean; alt: boolean; shift: boolean; key: string };

/** The parts of a keyboard event the registry reads. */
export type KeyLike = {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  getModifierState?: (key: string) => boolean;
};

/** AltGr (Ctrl+Alt on Windows layouts) types characters; it is never a shortcut. */
const altGraph = (event: KeyLike): boolean => event.getModifierState?.("AltGraph") === true;

/** Keys that are not a key press of their own: dead keys, input-method composition, lock keys. */
const UNBINDABLE_KEYS = new Set(["Dead", "Process", "Unidentified", "CapsLock", "NumLock", "ScrollLock"]);

const MODIFIER_KEYS = new Set(["Control", "Meta", "Alt", "Shift", "AltGraph", "OS"]);

const normalKey = (key: string): string => (key === " " ? "Space" : key.length === 1 ? key.toLowerCase() : key);

/** Parses "Mod+Shift+K"; null when it is malformed (no key, a repeated or unknown modifier). */
export function parseChord(text: string): Chord | null {
  if (typeof text !== "string" || text.length === 0) return null;
  // A trailing "+" is the plus key itself ("Mod++").
  const parts = text.endsWith("++") ? [...text.slice(0, -2).split("+"), "+"] : text.split("+");
  const key = parts.pop();
  if (!key) return null;
  const chord: Chord = { mod: false, alt: false, shift: false, key: normalKey(key) };
  for (const part of parts) {
    const lower = part.toLowerCase();
    const flag = lower === "mod" ? "mod" : lower === "alt" ? "alt" : lower === "shift" ? "shift" : null;
    if (!flag || chord[flag]) return null;
    chord[flag] = true;
  }
  return MODIFIER_KEYS.has(key) ? null : chord;
}

/** The canonical text of a chord: modifiers in Mod, Alt, Shift order, letters upper-case. */
export function chordText(chord: Chord): string {
  const key = chord.key.length === 1 ? chord.key.toUpperCase() : chord.key;
  return [chord.mod && "Mod", chord.alt && "Alt", chord.shift && "Shift", key].filter(Boolean).join("+");
}

/** A chord in canonical form, or null if it does not parse. */
export function normalizeChord(text: string): string | null {
  const chord = parseChord(text);
  return chord ? chordText(chord) : null;
}

/**
 * The chord an event makes, for the rebinding box; null while only modifiers are down. Ctrl and
 * Cmd both count as Mod, so a binding made on one platform works on another.
 */
export function chordFromEvent(event: KeyLike): string | null {
  if (MODIFIER_KEYS.has(event.key) || altGraph(event)) return null;
  return chordText({ mod: event.ctrlKey || event.metaKey, alt: event.altKey, shift: event.shiftKey, key: normalKey(event.key) });
}

/** Whether an event is exactly this chord (an extra modifier does not match). */
export function matchesChord(event: KeyLike, text: string): boolean {
  const chord = parseChord(text);
  return (
    chord !== null &&
    !altGraph(event) &&
    chord.mod === (event.ctrlKey || event.metaKey) &&
    chord.alt === event.altKey &&
    chord.shift === event.shiftKey &&
    (chord.key === normalKey(event.key) ||
      // Shift turns "." into ">" on many layouts.
      (chord.shift && chord.key === "." && event.key === ">"))
  );
}

/**
 * Whether a chord may be bound at all: it needs Mod or Alt (or be a function key), so a bound
 * shortcut never fires while typing text. Returns the reason it may not, or null.
 */
export function chordProblem(text: string): string | null {
  const chord = parseChord(text);
  if (!chord) return "That is not a key combination.";
  if (chord.key === "Escape") return "Escape is kept for closing things.";
  if (UNBINDABLE_KEYS.has(chord.key)) return "That key cannot be used in a shortcut.";
  // Ctrl+Alt is how AltGr types characters on many layouts; a shortcut there would block typing them.
  if (chord.mod && chord.alt && chord.key.length === 1 && !/^[a-z]$/.test(chord.key)) {
    return "Ctrl+Alt with that key types a character on some keyboard layouts.";
  }
  if (/^F\d{1,2}$/.test(chord.key)) return null;
  if (!chord.mod && !chord.alt) return "Hold Ctrl (Cmd on macOS) or Alt as well, so typing is not caught.";
  return null;
}

const byId = new Map<ShortcutId, ShortcutAction>(SHORTCUT_ACTIONS.map((action) => [action.id, action]));

export const isShortcutId = (id: string): id is ShortcutId => byId.has(id as ShortcutId);

/** The binding in force for an action: the user's, else the default. */
export function bindingFor(overrides: ShortcutOverrides | undefined, id: ShortcutId): string {
  return overrides?.[id] ?? byId.get(id)!.default;
}

/** Every action's binding in force, in registry order. */
export function allBindings(overrides: ShortcutOverrides | undefined): { action: ShortcutAction; chord: string }[] {
  return SHORTCUT_ACTIONS.map((action) => ({ action, chord: bindingFor(overrides, action.id) }));
}

/** Whether an event triggers an action under the bindings in force. */
export const triggers = (event: KeyLike, overrides: ShortcutOverrides | undefined, id: ShortcutId): boolean =>
  matchesChord(event, bindingFor(overrides, id));

export type Conflict = { with: ShortcutId | "reserved"; label: string };

/**
 * What a chord would clash with if `id` were bound to it: another action holding it now, or a
 * reserved chord (`reserved` adds to RESERVED_CHORDS, e.g. the push-to-talk key). Compared in
 * canonical form, so different spellings of one chord are the same.
 */
export function findConflict(
  overrides: ShortcutOverrides | undefined,
  id: ShortcutId,
  chord: string,
  reserved: readonly string[] = [],
): Conflict | null {
  const wanted = normalizeChord(chord);
  if (!wanted) return null;
  for (const { action, chord: held } of allBindings(overrides)) {
    if (action.id !== id && normalizeChord(held) === wanted) return { with: action.id, label: action.label };
  }
  for (const fixed of [...RESERVED_CHORDS, ...reserved]) {
    if (normalizeChord(fixed) === wanted) return { with: "reserved", label: reservedUse(fixed, reserved) };
  }
  return null;
}

/**
 * The push-to-talk key as saved: "off", or a chord that writes Mod as "Ctrl" ("Ctrl+Space"), the
 * spelling older versions saved.
 */
export type PttKey = string;

export const DEFAULT_PTT_KEY: PttKey = "Ctrl+Space";

/** The saved push-to-talk key as a registry chord; null when it is off or does not parse. */
export const pttChord = (key: PttKey): string | null =>
  key === "off" ? null : normalizeChord(key.replace(/^Ctrl\+/, "Mod+"));

/** A saved push-to-talk key made safe to use: one that is not "off" or a bindable chord is the default. */
export function savedPttKey(saved: unknown): PttKey {
  if (saved === "off") return saved;
  const chord = typeof saved === "string" ? pttChord(saved) : null;
  return chord && chordProblem(chord) === null ? (saved as string) : DEFAULT_PTT_KEY;
}

export type PttChoice = { readonly ok: true; readonly value: PttKey } | { readonly ok: false; readonly error: string };

/**
 * Whether a chord may become the push-to-talk key: the value to save, or why not, with what
 * already uses it named. A shortcut's default is refused too, even while that shortcut is
 * rebound, so its Reset can never put two uses on one key.
 */
export function choosePttKey(
  overrides: ShortcutOverrides | undefined,
  chord: string,
  show: (chord: string) => string = (text) => formatChord(text, false),
): PttChoice {
  const refuse = (error: string): PttChoice => ({ ok: false, error });
  const parsed = parseChord(chord);
  if (!parsed) return refuse("That is not a key combination.");
  const wanted = chordText(parsed);
  // Every Enter combination but Shift+Enter (a new line) sends or steers.
  if (parsed.key === "Enter") return refuse(`${show(wanted)} is already used by sending a message.`);
  const problem = chordProblem(wanted);
  if (problem) return refuse(problem);
  const holder = allBindings(overrides).find((binding) => normalizeChord(binding.chord) === wanted)?.action;
  if (holder) return refuse(`${show(wanted)} is already used by the ${holder.label} shortcut.`);
  const owner = SHORTCUT_ACTIONS.find((action) => normalizeChord(action.default) === wanted);
  if (owner) return refuse(`${show(wanted)} is the default of the ${owner.label} shortcut, so it stays with it.`);
  if (RESERVED_CHORDS.some((fixed) => normalizeChord(fixed) === wanted)) {
    return refuse(`${show(wanted)} is already used by text editing.`);
  }
  return { ok: true, value: wanted.replace(/^Mod\+/, "Ctrl+") };
}

/** A keyboard event as push-to-talk reads it: the space bar is "Space" whatever character it types. */
export const pttEvent = (event: KeyLike & { code?: string }): KeyLike => ({
  key: event.code === "Space" ? "Space" : event.key,
  ctrlKey: event.ctrlKey,
  metaKey: event.metaKey,
  altKey: event.altKey,
  shiftKey: event.shiftKey,
  getModifierState: (name) => event.getModifierState?.(name) === true,
});

/** Every pair of actions that share a binding under these overrides (empty when consistent). */
export function conflictsIn(overrides: ShortcutOverrides | undefined): [ShortcutId, ShortcutId][] {
  const all = allBindings(overrides);
  const pairs: [ShortcutId, ShortcutId][] = [];
  for (let i = 0; i < all.length; i++) {
    for (let j = i + 1; j < all.length; j++) {
      if (normalizeChord(all[i]!.chord) === normalizeChord(all[j]!.chord)) pairs.push([all[i]!.action.id, all[j]!.action.id]);
    }
  }
  return pairs;
}

/** Sets one binding; one equal to the default is dropped, so the default can move later. */
export function withBinding(overrides: ShortcutOverrides | undefined, id: ShortcutId, chord: string): ShortcutOverrides {
  const next: ShortcutOverrides = { ...(overrides ?? {}) };
  const canonical = normalizeChord(chord);
  if (!canonical || canonical === normalizeChord(byId.get(id)!.default)) delete next[id];
  else next[id] = canonical;
  return next;
}

/** Takes one action back to its default. */
export function withoutBinding(overrides: ShortcutOverrides | undefined, id: ShortcutId): ShortcutOverrides {
  const next: ShortcutOverrides = { ...(overrides ?? {}) };
  delete next[id];
  return next;
}

/**
 * Makes whatever was saved safe to use: drops actions that no longer exist, values that do not
 * parse or may not be bound, ones equal to the default, and any binding that clashes with
 * another action or a reserved chord (that action goes back to its default; the result is
 * checked again until it is consistent).
 */
export function sanitizeOverrides(saved: unknown, reserved: readonly string[] = []): ShortcutOverrides {
  let result: ShortcutOverrides = {};
  if (saved && typeof saved === "object" && !Array.isArray(saved)) {
    for (const action of SHORTCUT_ACTIONS) {
      const value = (saved as Record<string, unknown>)[action.id];
      if (typeof value !== "string") continue;
      const chord = normalizeChord(value);
      if (chord && chordProblem(chord) === null) result = withBinding(result, action.id, chord);
    }
  }
  for (let pass = 0; pass <= SHORTCUT_ACTIONS.length; pass++) {
    const clash = SHORTCUT_ACTIONS.find(
      (action) => result[action.id] !== undefined && findConflict(result, action.id, result[action.id]!, reserved) !== null,
    );
    if (!clash) break;
    result = withoutBinding(result, clash.id);
  }
  // A default can itself collide with an override (another action took it): move that one back too.
  for (const [a, b] of conflictsIn(result)) {
    if (result[b] !== undefined) result = withoutBinding(result, b);
    else if (result[a] !== undefined) result = withoutBinding(result, a);
  }
  return result;
}

/** The action whose binding in force is one of these chords, if any (checked when a reserved key changes). */
export function shortcutHolding(overrides: ShortcutOverrides | undefined, chords: readonly string[]): ShortcutAction | null {
  const wanted = new Set(chords.map(normalizeChord));
  return allBindings(overrides).find(({ chord }) => wanted.has(normalizeChord(chord)))?.action ?? null;
}

/** A chord as this platform writes it: "Mod+," is "Ctrl+," here and "⌘," on macOS. */
export function formatChord(chord: string, mac: boolean): string {
  return mac
    ? chord.replace(/Mod\+/g, "⌘").replace(/Shift\+/g, "⇧").replace(/Alt\+/g, "⌥")
    : chord.replace(/Mod\+/g, "Ctrl+");
}

// The desktop app's own settings: appearance, chat, notifications, startup, and updates. They are kept in
// the local `settings` document (store.ts), so they persist across versions; fields a newer
// version added are filled from the defaults, and fields an older one does not know are kept.
// Daemon settings (models, runtimes, tools) live in the daemon's config file instead.

import { createContext, useContext } from "react";

import { toggleMark, type ModelMark, type ModelMarks } from "../models/modelPrefs.ts";
import { rememberGlass, rememberPalettes, rememberTheme } from "../shared/boot.ts";
import { requestWindowGlass } from "../shared/windowGlass.ts";
import { DEFAULT_SLIDERS, fractionText, slidersInEffect, slidersOf, wantsNativeGlass, type Sliders } from "./glass.ts";
import { DEFAULT_PALETTES, palettesOf, type DarkPalette, type LightPalette } from "./palettes.ts";
import { migrateAccent, migratePalettes, REDUCED_QUERIES, resolvedTransparency, SETTINGS_VERSION, windowFrameOf, type Transparency, type WindowFrame } from "./appearance.ts";
import { getDoc, setDoc, takeLegacy } from "../shared/store.ts";
import { APP_SCALE_CHORDS, pttChord, sanitizeOverrides, savedPttKey, type ShortcutOverrides } from "./shortcuts.ts";
import { migrateTour, type TourState } from "../tour/tourSteps.ts";
import type { PttKey } from "../sessions/voice.ts";
import { cell } from "../shared/cell.ts";

export type Density = "compact" | "comfortable" | "spacious";
export type Accent =
  | "white"
  | "cyan"
  | "teal"
  | "green"
  | "lime"
  | "amber"
  | "orange"
  | "rose"
  | "magenta"
  | "violet"
  | "indigo"
  | "blue"
  | "sky"
  | "red"
  | "silver";
/** Days between automatic update checks. */
export type UpdateInterval = 1 | 7 | 28;
export type ProseFont = "sans" | "serif" | "mono";
export type SendKey = "enter" | "mod-enter";
/** Light or dark surfaces; "system" follows the operating system. */
export type Theme = "system" | "light" | "dark";
/** How much of the agent's work a session's transcript shows. */
export type TranscriptView = "summary" | "normal" | "thinking" | "verbose";
const TRANSCRIPT_VIEWS: readonly TranscriptView[] = ["summary", "normal", "thinking", "verbose"];
export type { Transparency } from "./appearance.ts";

export type AppSettings = {
  // Appearance
  theme: Theme;
  /** The background colour (colours.ts), under both names; `darkPalette` is the one the row writes (palettes.ts). */
  darkPalette: DarkPalette;
  lightPalette: LightPalette;
  transparency: Transparency;
  /** How much of the desktop shows through the window, and how thin the panes are: fractions, 0 solid (glass.ts). */
  windowTransparency: number;
  glassTransparency: number;
  /** The system's title bar or Imperium's own; applies at the next start. */
  windowFrame: WindowFrame;
  uiScale: number;
  proseScale: number;
  codeScale: number;
  density: Density;
  maxProseCh: number;
  accent: Accent;
  proseFont: ProseFont;
  reduceMotion: boolean;
  // Chat
  sendKey: SendKey;
  renderMarkdown: boolean;
  wrapCode: boolean;
  autoScroll: boolean;
  transcriptView: TranscriptView;
  /** Hold to record speech into the composer; "off" leaves only the mic button. */
  pushToTalkKey: PttKey;
  // Notifications
  soundOnApproval: boolean;
  soundOnFinish: boolean;
  titleBadge: boolean;
  /** System notifications only while no Imperium window has focus. */
  notifyOnlyInBackground: boolean;
  notifyApproval: boolean;
  notifyFinished: boolean;
  notifyFailed: boolean;
  notifyBudget: boolean;
  notifyDownload: boolean;
  notifyUpdate: boolean;
  notifyInitiative: boolean;
  // Startup
  restoreSession: boolean;
  autoStartDaemon: boolean;
  // Updates (read by the native side at startup too; see src-tauri/src/update.rs)
  updateIntervalDays: UpdateInterval;
  checkUpdatesAtLogin: boolean;
  // Mods: by id; a mod without an entry is on only if the user installed it (not bundled).
  enabledMods: Record<string, boolean>;
  // Models: favourites and hidden ones, by spec (modelPrefs.ts).
  modelMarks: ModelMarks;
  // The first-run suggestion of Imperium's own model was dismissed (houseModels.ts).
  houseModelsDismissed: boolean;
  // The first-run tour: how it last ended, null until it has run (tourSteps.ts).
  tour: TourState;
  // The contextual first-use tips already shown, by id (tips.ts); each shows once.
  tipsSeen: string[];
  // Keyboard shortcuts the user rebound, by action; the rest use their defaults (shortcuts.ts).
  shortcuts: ShortcutOverrides;
};

/** The settings each display control used to be called. */
export type DisplaySettings = AppSettings;

export const DEFAULT_SETTINGS: AppSettings = {
  theme: "system",
  ...DEFAULT_PALETTES,
  transparency: "system",
  ...DEFAULT_SLIDERS,
  windowFrame: "system",
  uiScale: 1,
  proseScale: 0.95,
  codeScale: 0.95,
  density: "comfortable",
  maxProseCh: 90,
  accent: "white",
  proseFont: "sans",
  reduceMotion: false,
  sendKey: "enter",
  renderMarkdown: true,
  wrapCode: false,
  autoScroll: true,
  transcriptView: "normal",
  pushToTalkKey: "Ctrl+Space",
  soundOnApproval: true,
  soundOnFinish: false,
  titleBadge: true,
  notifyOnlyInBackground: true,
  notifyApproval: true,
  notifyFinished: true,
  notifyFailed: true,
  notifyBudget: true,
  notifyDownload: true,
  notifyUpdate: true,
  notifyInitiative: true,
  restoreSession: true,
  autoStartDaemon: true,
  updateIntervalDays: 1,
  checkUpdatesAtLogin: false,
  enabledMods: {},
  modelMarks: {},
  houseModelsDismissed: false,
  tour: null,
  tipsSeen: [],
  shortcuts: {},
};

/** The saved document: the settings plus a version for future migrations. */
type Saved = Partial<AppSettings> & { version?: number };

/** 2: white became the default accent; 3: one background colour (appearance.ts). */
const VERSION = SETTINGS_VERSION;

export function loadSettings(): AppSettings {
  let saved = getDoc<Saved>("settings");
  if (!saved) {
    // Before version 1 only the display settings existed, in local storage.
    const legacy = takeLegacy<Saved>("imperium.display");
    // A new install has not seen the tour (an explicit null, so a later load does not take it
    // for an older install); display settings from before version 1 mean an existing one.
    saved = { ...(legacy ?? {}), tour: legacy ? migrateTour({}) : null };
    const accent = legacy ? migrateAccent(legacy) : null;
    if (accent) saved = { ...saved, accent };
    setDoc("settings", { ...saved, version: VERSION });
  } else {
    // A document from before the tour existed: its user is not new.
    const tour = migrateTour(saved);
    const accent = migrateAccent(saved);
    const palettes = migratePalettes(saved, resolvedTheme(saved.theme ?? "system"));
    if (tour || accent || (saved.version ?? 1) < VERSION) {
      saved = { ...saved, ...(tour ? { tour } : {}), ...(accent ? { accent } : {}), ...(palettes ?? {}) };
      setDoc("settings", { ...saved, version: VERSION });
    }
  }
  const merged = { ...DEFAULT_SETTINGS, ...saved };
  merged.pushToTalkKey = savedPttKey(merged.pushToTalkKey);
  if (!TRANSCRIPT_VIEWS.includes(merged.transcriptView)) merged.transcriptView = DEFAULT_SETTINGS.transcriptView;
  // A document from before shortcuts could be rebound has none; one with stale or clashing
  // bindings (an action removed, a default another action now holds) is cleaned.
  // A document from before the palettes has none and gets the default; one naming a colour
  // this version does not have (a downgrade) falls back to the default too.
  const shortcuts = sanitizeOverrides(saved.shortcuts, reservedChords(merged));
  const shortcutsChanged = JSON.stringify(saved.shortcuts ?? {}) !== JSON.stringify(shortcuts);
  const pushToTalkChanged = saved.pushToTalkKey !== undefined && saved.pushToTalkKey !== merged.pushToTalkKey;
  if (shortcutsChanged || pushToTalkChanged) {
    setDoc("settings", { ...saved, pushToTalkKey: merged.pushToTalkKey, shortcuts, version: VERSION });
  }
  return { ...merged, ...palettesOf(merged), ...slidersOf(merged), windowFrame: windowFrameOf(merged.windowFrame), shortcuts };
}

/** The chords no rebindable shortcut may take: app scale keys and the push-to-talk key. */
export const reservedChords = (settings: Pick<AppSettings, "pushToTalkKey">): string[] => {
  const chord = pttChord(settings.pushToTalkKey);
  return [...APP_SCALE_CHORDS, ...(chord ? [chord] : [])];
};

export function saveSettings(settings: AppSettings): void {
  // Keep fields this version does not know, so a downgrade then upgrade loses nothing.
  // Both palette names are written with the one colour: main.rs reads the one of the theme.
  setDoc("settings", { ...getDoc<Saved>("settings"), ...settings, ...palettesOf(settings), version: VERSION });
}

/** Bundled mods that are on until the user turns them off; other bundled mods are opt-in. */
export const BUNDLED_ON_BY_DEFAULT = ["imperium-nursery"];

/**
 * Whether a mod's panels show: the user's choice, else on for mods the user installed and the
 * bundled ones above. Mods an agent installed (their source names a session) are opt-in, like
 * other bundled ones.
 */
export function modEnabled(
  settings: AppSettings,
  mod: {
    id: string;
    bundled: boolean;
    installed_from?: { session_id: string | null } | null;
    opt_in?: boolean;
    modified?: boolean;
  },
): boolean {
  // A mod whose files changed since the user approved it stays off, whatever was saved.
  if (mod.modified) return false;
  const byAgent = Boolean(mod.installed_from?.session_id) || Boolean(mod.opt_in);
  return settings.enabledMods[mod.id] ?? (mod.bundled ? BUNDLED_ON_BY_DEFAULT.includes(mod.id) : !byAgent);
}

const DENSITY_SPACE: Record<Density, number> = { compact: 0.7, comfortable: 1, spacious: 1.35 };

/**
 * Accent colours, the default first and then in hue order for the swatch grid: the dark-theme fill the swatch shows. Every accent
 * has a dark and a light value in packages/ui styles/tokens.css, selected with `data-accent` on the root element.
 */
export const ACCENTS: Record<Accent, { label: string; base: string }> = {
  white: { label: "White", base: "#ffffff" },
  cyan: { label: "Cyan", base: "#1fb2c8" },
  teal: { label: "Teal", base: "#22b39a" },
  green: { label: "Green", base: "#3fbf7f" },
  lime: { label: "Lime", base: "#9cc43a" },
  amber: { label: "Amber", base: "#e0a33a" },
  orange: { label: "Orange", base: "#e57a3c" },
  rose: { label: "Rose", base: "#e0607e" },
  magenta: { label: "Magenta", base: "#cf62c4" },
  violet: { label: "Violet", base: "#9b7cf0" },
  indigo: { label: "Indigo", base: "#6f7bea" },
  blue: { label: "Blue", base: "#3d8fe0" },
  sky: { label: "Sky", base: "#38bdf8" },
  silver: { label: "Silver", base: "#b9b3a7" },
  red: { label: "Red", base: "#c62836" },
};

const PROSE_FONTS: Record<ProseFont, string> = {
  sans: "var(--font-ui)",
  serif: 'Charter, "Iowan Old Style", Georgia, Cambria, serif',
  mono: "var(--font-code)",
};

const LIGHT_QUERY = "(prefers-color-scheme: light)";

/** The theme in effect: the chosen one, or the operating system's under "system". */
export function resolvedTheme(theme: Theme): "light" | "dark" {
  if (theme === "light" || theme === "dark") return theme;
  return typeof window !== "undefined" && window.matchMedia?.(LIGHT_QUERY).matches ? "light" : "dark";
}

/** Stops following the operating system's theme (set while the setting is "system"). */
const stopFollowingSystem = cell<(() => void) | null>(null);

/** Sets `data-theme` on the root, which packages/ui styles/tokens.css keys the light tokens on. */
function applyTheme(theme: Theme): void {
  const root = document.documentElement;
  root.dataset.theme = resolvedTheme(theme);
  stopFollowingSystem.get()?.();
  stopFollowingSystem.set(null);
  if (theme !== "system" || !window.matchMedia) return;
  const query = window.matchMedia(LIGHT_QUERY);
  const follow = () => {
    root.dataset.theme = resolvedTheme("system");
  };
  query.addEventListener("change", follow);
  stopFollowingSystem.set(() => query.removeEventListener("change", follow));
}

/** Stops following the operating system's transparency and contrast preferences. */
const stopFollowingTransparency = cell<(() => void) | null>(null);

/** What the sliders are to show: the two fractions, and whether reduced transparency overrides them. */
type GlassWanted = { sliders: Sliders; reduced: boolean };

/**
 * What this window knows about its glass, in one place: whether the shell last said the window
 * is native glass (it starts from what boot.js remembered), what the shell was last asked for
 * (so it is asked only when the answer could change), and what is wanted now. The shell answers
 * later, and the answer is applied to what is wanted then, never to what was wanted when it was asked.
 */
const glass: { native: boolean; asked: boolean | null; wanted: GlassWanted | null } = {
  native: typeof document !== "undefined" && document.documentElement.dataset.native === "on",
  asked: null,
  wanted: null,
};

/** A detached panel's window (`?panel=`): always solid, and it shares local storage with the main window. */
const isPanelWindow = (): boolean => typeof window !== "undefined" && new URLSearchParams(window.location.search).has("panel");

/**
 * Writes the two sliders, as they are in effect, where tokens.css reads them: `--glass-t` and
 * `--window-t` on the root's own style, and `data-native` while the window is native glass.
 * The main window remembers them for its next first paint (boot.js); a panel's window does not,
 * or it would overwrite the main window's keys with its own solid state.
 */
function paintGlass({ sliders, reduced }: GlassWanted): void {
  const root = document.documentElement;
  const native = glass.native && wantsNativeGlass(sliders, reduced);
  const inEffect = slidersInEffect(sliders, reduced, native);
  const glassText = fractionText(inEffect.glassTransparency);
  const through = fractionText(inEffect.windowTransparency);
  root.style.setProperty("--glass-t", glassText);
  root.style.setProperty("--window-t", through);
  root.dataset.native = native ? "on" : "off";
  if (!isPanelWindow()) rememberGlass({ glass: glassText, window: through, native });
}

/**
 * Shows the sliders: at once with what is known, and, when the window should become native glass
 * or stop being it, again when the shell has answered. The page never thins its ground before
 * the shell says the effect is on, so a window without it stays solid.
 */
function showGlass(sliders: Sliders, reduced: boolean): void {
  const wanted = { sliders, reduced };
  glass.wanted = wanted;
  paintGlass(wanted);
  const want = wantsNativeGlass(sliders, reduced);
  if (glass.asked === want) return;
  glass.asked = want;
  void requestWindowGlass(want).then((on) => {
    glass.native = on;
    // Whatever is wanted by now: a slider moved while the shell was answering keeps its new value.
    if (glass.wanted) paintGlass(glass.wanted);
  });
}

/**
 * Sets `data-transparency` on the root, which packages/ui styles/tokens.css keys the opaque glass
 * tokens on, and shows the two transparency sliders; reduced transparency makes both solid.
 */
function applyTransparency(transparency: Transparency, sliders: Sliders): void {
  const root = document.documentElement;
  const matches = (query: string) => Boolean(window.matchMedia?.(query).matches);
  const apply = () => {
    const mode = resolvedTransparency(transparency, matches);
    root.dataset.transparency = mode;
    showGlass(sliders, mode === "reduced");
  };
  apply();
  stopFollowingTransparency.get()?.();
  stopFollowingTransparency.set(null);
  if (!window.matchMedia) return;
  const queries = REDUCED_QUERIES.map((query) => window.matchMedia(query));
  for (const query of queries) query.addEventListener("change", apply);
  stopFollowingTransparency.set(() => {
    for (const query of queries) query.removeEventListener("change", apply);
  });
}

/** Writes the settings to the CSS custom properties and classes every component styles from. */
export function applySettings(settings: AppSettings): void {
  const root = document.documentElement;
  const style = root.style;
  applyTheme(settings.theme);
  applyTransparency(settings.transparency, slidersOf(settings));
  rememberTheme(settings.theme);
  // Each theme's palette is a token set in tokens.css, keyed on these two attributes.
  const palettes = palettesOf(settings);
  root.dataset.dark = palettes.darkPalette;
  root.dataset.light = palettes.lightPalette;
  rememberPalettes(palettes);
  style.setProperty("--ui-scale", String(settings.uiScale));
  style.setProperty("--prose-scale", String(settings.proseScale));
  style.setProperty("--code-scale", String(settings.codeScale));
  style.setProperty("--space-scale", String(DENSITY_SPACE[settings.density]));
  style.setProperty("--prose-max", `${settings.maxProseCh}ch`);
  // The accent's colours come from tokens.css, per theme, so the light theme's values win (K8).
  root.dataset.accent = settings.accent in ACCENTS ? settings.accent : "white";
  style.setProperty("--font-prose", PROSE_FONTS[settings.proseFont] ?? PROSE_FONTS.sans);
  root.classList.toggle("reduce-motion", settings.reduceMotion);
  root.classList.toggle("wrap-code", settings.wrapCode);
}

/** The current settings, for components that follow them (chat input, rendering). */
export const SettingsContext = createContext<AppSettings>(DEFAULT_SETTINGS);
/** Whether motion is reduced: the app's Reduce motion setting (the root's `reduce-motion` class) or the operating system's preference. For motion started from script, which the CSS rule cannot stop. */
export function prefersReducedMotion(): boolean {
  return document.documentElement.classList.contains("reduce-motion") || window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

export const useSettings = () => useContext(SettingsContext);

/** Changes the settings from inside a panel: applied at once, saved, and shared with the other windows. */
export type ChangeSettings = (change: (current: AppSettings) => AppSettings) => void;
export const ChangeSettingsContext = createContext<ChangeSettings>(() => undefined);
export const useChangeSettings = () => useContext(ChangeSettingsContext);

/** The model marks (favourite, hidden) and a toggle for one, for the model lists. */
export function useModelMarks(): { marks: ModelMarks; toggle: (spec: string, mark: ModelMark) => void } {
  const settings = useSettings();
  const change = useChangeSettings();
  return {
    marks: settings.modelMarks,
    toggle: (spec, mark) => change((current) => ({ ...current, modelMarks: toggleMark(current.modelMarks, spec, mark) })),
  };
}

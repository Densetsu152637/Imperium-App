// What the Team page sends and takes: the desktop preferences of a settings export and import,
// copied field by field, and the daemon calls. Nothing else of the app's documents leaves or
// changes. The daemon cuts the same list again.

import type { ConfigImportResult, ConfigProposal, TeamPushResult } from "@imperium/protocol";

import type { Layout } from "../layout/state.ts";
import type { AppSettings } from "./settings.ts";
import { RESERVED_CHORDS, chordProblem, normalizeChord, pttChord } from "./shortcuts.ts";

/** The preferences that may travel, besides every boolean `notify*` setting. */
const SETTINGS = [
  "theme", "accent", "transparency", "uiScale", "proseScale", "codeScale", "maxProseCh", "density", "proseFont",
  "reduceMotion", "sendKey", "renderMarkdown", "wrapCode", "autoScroll", "pushToTalkKey", "shortcuts",
  "soundOnApproval", "soundOnFinish", "titleBadge",
] as const;
const LAYOUT = ["sizes", "arrangement", "hidden", "introduced", "modules", "collapsed", "projectView", "sessionSort"] as const;

export type DesktopPersonal = { settings?: Record<string, unknown>; layout?: Record<string, unknown> };

const travels = (key: string, value: unknown): boolean =>
  (SETTINGS as readonly string[]).includes(key) || (key.startsWith("notify") && typeof value === "boolean");

export function desktopPersonal(settings: AppSettings, layout: Layout): DesktopPersonal {
  const given = layout as unknown as Record<string, unknown>;
  return {
    settings: Object.fromEntries(Object.entries(settings).filter(([key, value]) => travels(key, value))),
    layout: Object.fromEntries(LAYOUT.filter((key) => given[key] !== undefined).map((key) => [key, given[key]])),
  };
}

const sameShape = (mine: unknown, theirs: unknown): boolean =>
  mine === undefined || mine === null || theirs === null
    ? true
    : Array.isArray(mine) === Array.isArray(theirs) && typeof mine === typeof theirs;

/** The fields of an imported desktop section to change. A shortcut on a reserved chord is left out. */
export function importedDesktop(desktop: DesktopPersonal | undefined, settings: AppSettings, layout: Layout) {
  const notices: string[] = [];
  const next: Record<string, unknown> = {};
  const nextLayout: Record<string, unknown> = {};
  const mine = settings as unknown as Record<string, unknown>;
  const mineLayout = layout as unknown as Record<string, unknown>;
  for (const [key, value] of Object.entries(desktop?.settings ?? {})) {
    if (!travels(key, value) || !sameShape(mine[key], value)) continue;
    if (key !== "shortcuts") next[key] = value;
  }
  const ptt = pttChord((next.pushToTalkKey ?? settings.pushToTalkKey) as AppSettings["pushToTalkKey"]);
  const reserved = [...RESERVED_CHORDS, ...(ptt ? [ptt] : [])].map((chord) => normalizeChord(chord));
  const shortcuts = desktop?.settings?.shortcuts;
  if (shortcuts && typeof shortcuts === "object") {
    const kept: Record<string, unknown> = { ...settings.shortcuts };
    for (const [action, chord] of Object.entries(shortcuts)) {
      if (typeof chord !== "string") continue;
      if (chord && (chordProblem(chord) !== null || reserved.includes(normalizeChord(chord)))) {
        notices.push(`Skipped the shortcut ${chord} for ${action}: that key is reserved.`);
      } else kept[action] = chord;
    }
    next.shortcuts = kept;
  }
  for (const key of LAYOUT) {
    const value = desktop?.layout?.[key];
    if (value !== undefined && sameShape(mineLayout[key], value)) nextLayout[key] = value;
  }
  return { settings: next as Partial<AppSettings>, layout: nextLayout as Partial<Layout>, notices };
}

export type Caller = { call: <Result>(method: string, params?: unknown) => Promise<Result> };

export type Documents = {
  settings: AppSettings;
  layout: Layout;
  onSettings: (settings: AppSettings) => void;
  onLayout: (patch: Partial<Layout>) => void;
};

/** Imports a settings file and applies its desktop section; a refused call changes nothing. */
export async function importSettings(caller: Caller, text: string, documents: Documents): Promise<string[]> {
  const result = await caller.call<ConfigImportResult & { desktop?: DesktopPersonal }>("config.import", { text });
  const desktop = importedDesktop(result.desktop, documents.settings, documents.layout);
  const changed = Object.keys(desktop.settings).length + Object.keys(desktop.layout).length > 0;
  if (Object.keys(desktop.settings).length) documents.onSettings({ ...documents.settings, ...desktop.settings });
  if (Object.keys(desktop.layout).length) documents.onLayout(desktop.layout);
  const waiting = result.proposals.filter((proposal) => proposal.state === "pending").length;
  return [
    ...(waiting === 0 && !changed ? ["Nothing waits for you and no app setting changed."] : []),
    ...(waiting > 0 ? [`${waiting} ${waiting === 1 ? "change waits" : "changes wait"} under Proposals.`] : []),
    ...result.notices,
    ...desktop.notices,
  ];
}

export const decide = (caller: Caller, id: string, accept: boolean): Promise<unknown> =>
  caller.call(accept ? "config.accept" : "config.decline", { id });

/** The folder slots of the team templates the user accepted, by template name. */
export function acceptedTemplates(proposals: readonly ConfigProposal[]): { name: string; slots: string[] }[] {
  const templates = new Map<string, string[]>();
  for (const proposal of proposals) {
    if (proposal.kind !== "template" || proposal.state !== "accepted") continue;
    const after = proposal.after as { name?: unknown; slots?: unknown } | undefined;
    if (typeof after?.name !== "string") continue;
    templates.set(after.name, Array.isArray(after.slots) ? after.slots.filter((slot) => typeof slot === "string") : []);
  }
  return [...templates].map(([name, slots]) => ({ name, slots }));
}

export const allBound = (slots: readonly string[], folders: Record<string, string>): boolean =>
  slots.every((slot) => (folders[slot] ?? "").trim() !== "");

export const previewPush = (caller: Caller, message: string): Promise<TeamPushResult> =>
  caller.call<TeamPushResult>("team.push", { message, dry_run: true });

/** Whether a push failed because the repository moved, so that pull and retry helps. */
export const remoteMoved = (error: string): boolean => /moved since the last pull|push was refused/.test(error);

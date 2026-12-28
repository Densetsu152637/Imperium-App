// What Settings → Data and storage → Reset app settings resets (S-08, owner decision 2026-12-20):
// every app setting back to its default, but not what is the user's own data rather than a
// setting: mods' on/off choices, favourite and hidden models, the tour and the tips seen.
// Pure, so the reset question's names and count can be tested without the app.

/** Keys a reset keeps: user data and first-run state, not settings. */
export const KEPT_BY_RESET: ReadonlySet<string> = new Set(["tour", "tipsSeen", "modelMarks", "enabledMods"]);

/** Names of the reset keys that have no row of their own in Settings (FIELDS names the rest). */
export const RESET_NAMES: Readonly<Record<string, string>> = {
  shortcuts: "Keyboard shortcuts",
  transcriptView: "Transcript view",
  updateIntervalDays: "How often to check for updates",
  checkUpdatesAtLogin: "Check for updates at startup",
  houseModelsDismissed: "Dismissed model suggestions",
};

/** The keys a reset would change: those that differ from their default and are not kept. */
export function changedKeys<S extends object>(settings: S, defaults: S): (keyof S & string)[] {
  return (Object.keys(defaults) as (keyof S & string)[]).filter(
    (key) => !KEPT_BY_RESET.has(key) && JSON.stringify(settings[key]) !== JSON.stringify(defaults[key]),
  );
}

/** The settings after a reset: every default, the kept keys as they are. */
export function resetSettings<S extends object>(settings: S, defaults: S): S {
  const kept = Object.fromEntries([...KEPT_BY_RESET].filter((key) => key in settings).map((key) => [key, settings[key as keyof S]]));
  return { ...defaults, ...kept };
}

/** The changed keys by name, one per key: up to three, then a count ("A, B, C and 2 more"). */
export function changedNames(keys: readonly string[], nameOf: (key: string) => string | undefined): string {
  const names = keys.map((key) => nameOf(key) ?? RESET_NAMES[key] ?? key);
  if (names.length <= 1) return names[0] ?? "";
  if (names.length <= 3) return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
  return `${names.slice(0, 3).join(", ")} and ${names.length - 3} more`;
}

/** The reset question's text: how many settings change, which, and what is kept. */
export function resetQuestion(keys: readonly string[], nameOf: (key: string) => string | undefined): string {
  const count = keys.length;
  const subject = count === 1 ? "1 app setting goes" : `${count} app settings go`;
  return `${subject} back to the default: ${changedNames(keys, nameOf)}. Kept: mods you turned on or off, favourite and hidden models, the tour and tips, the settings under Agent and daemon, your layout and your sessions.`;
}

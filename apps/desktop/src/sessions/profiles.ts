// The Ratio profiles a new session can run (PROFILE-PICK): which of the packages the daemon's
// `harnesses.list` reports may be picked, which one the picker starts on (by the environment's
// default mode and the user's `harness.select`), what `session.create` is sent, and how the active profile of a session is
// named. Everything here is pure; the picker (panels/ProfileSelect.tsx) and session creation
// (sessions/createWithProfile.ts) use it.

import type { EnvironmentSessionDefaults, HarnessInfo, HarnessPackage, HarnessesListResult, HarnessProfile } from "@imperium/protocol";

/** The native loop's name: Imperium's own agent loop, with no Ratio profile. */
export const NATIVE = "native";

/** One profile the picker offers. */
export type ProfileOption = {
  /** What `session.create` is sent as `harness`: a profile's name, a qualified package or `native`. */
  readonly value: string;
  /** The name shown (`Emperor`). */
  readonly label: string;
  /** One line under it: the profile's description, else where the package comes from. */
  readonly description: string;
  /** The names `harness.select` may use for it (the value, the qualified and the bare package name). */
  readonly aliases: ReadonlyArray<string>;
};

/** What the picker knows from the daemon. */
export type ProfileChoices =
  /** Not asked yet, or still loading. */
  | { readonly kind: "loading" }
  /** The daemon has no `harnesses.list` (before protocol 0.103) or it failed: no picker, no `harness`. */
  | { readonly kind: "unavailable" }
  /** `ratio.enabled` is false: the picker is shown disabled and no `harness` is sent. */
  | { readonly kind: "off" }
  | { readonly kind: "ready"; readonly options: ReadonlyArray<ProfileOption>; readonly select: string };

/** `user:emperor` → `emperor`; a bare name is returned as it is. */
const bareName = (name: string): string => name.slice(name.lastIndexOf(":") + 1);

/** `emperor` → `Emperor`, for display. */
const titleCase = (name: string): string => (name ? name.charAt(0).toUpperCase() + name.slice(1) : name);

/** The display name of a package, profile or `harness` spec (`user:emperor` → `Emperor`). */
export const profileLabel = (name: string): string => titleCase(bareName(name.trim()));

/** Whether `pkg` can be a session's root harness: it has an `@turn` entry, is the one its name runs, and compiles. */
const pickable = (pkg: HarnessPackage): boolean => pkg.has_turn && pkg.active && !pkg.diagnostics;

/** The profile that names `pkg` by its own bare name (the shipped `emperor` profile runs `ratio:user:emperor`). */
const namingProfile = (pkg: HarnessPackage, profiles: ReadonlyArray<HarnessProfile>): HarnessProfile | undefined =>
  profiles.find((profile) => profile.name === bareName(pkg.name) && bareName(profile.harness.replace(/^ratio:/, "")) === bareName(pkg.name));

const packageOption = (pkg: HarnessPackage, profiles: ReadonlyArray<HarnessProfile>): ProfileOption => {
  const profile = namingProfile(pkg, profiles);
  const value = profile?.name ?? pkg.name;
  const origin = pkg.version ? `${pkg.source} · ${pkg.version}` : pkg.source;
  return {
    value,
    label: profileLabel(pkg.name),
    description: profile?.description || origin,
    aliases: [...new Set([value, pkg.name, bareName(pkg.name)])],
  };
};

/** The native loop, always offered first. */
const NATIVE_OPTION: ProfileOption = {
  value: NATIVE,
  label: "Native",
  description: "Imperium's own agent loop, without a Ratio profile",
  aliases: [NATIVE],
};

/**
 * The profiles that can run a session, from `harnesses.list`: `native`, then every package with an
 * `@turn` entry that is active and compiles, by name. `harness.offered` is what a model may name
 * and is no filter here; packages without `@turn` (Aedile, Apparitor, Quaestor) cannot be a root
 * and are left out. Whatever `ratio.enabled` says: the Settings window offers the same list for
 * the default.
 */
export const profileOptions = (list: HarnessesListResult): ReadonlyArray<ProfileOption> => [
  NATIVE_OPTION,
  ...list.packages
    .filter(pickable)
    .map((pkg) => packageOption(pkg, list.profiles))
    .toSorted((a, b) => a.label.localeCompare(b.label)),
];

/** What the new-session picker offers: the profiles that can run a session while Ratio is on, else nothing. */
export const profileChoices = (list: HarnessesListResult): ProfileChoices =>
  list.enabled ? { kind: "ready", select: list.select, options: profileOptions(list) } : { kind: "off" };

/** The option `harness.select` names, if the picker offers it. */
const defaultOption = (choices: ProfileChoices): ProfileOption | null =>
  choices.kind === "ready" ? (choices.options.find((option) => option.aliases.includes(choices.select.trim())) ?? null) : null;

/** The harness code mode runs when `harness.select` names none. */
const CODE_DEFAULT = "std:default";

/**
 * The option an untouched picker's session runs, as the daemon decides it: the environment's own
 * mode, else chat in Home and code in a custom one. Chat is the native loop; code is the
 * environment's profile, else a non-native `harness.select`, else `std:default`. Null when that
 * one is not offered: the daemon then starts the native loop.
 */
export const untouchedOption = (choices: ProfileChoices, home: boolean, own?: EnvironmentSessionDefaults): ProfileOption | null => {
  if (choices.kind !== "ready") return null;
  const select = choices.select.trim();
  const code = own?.profile ?? (select === "" || select === NATIVE ? CODE_DEFAULT : select);
  const mode = own?.mode ?? (home ? "chat" : "code");
  const wanted = mode === "chat" ? NATIVE : code;
  return choices.options.find((option) => option.aliases.includes(wanted)) ?? null;
};

/**
 * The value the picker shows: the user's pick for this session if it is still offered, else what
 * the daemon starts when nothing is named ([`untouchedOption`]), else `native`. Null while Ratio
 * is off, the daemon has no profiles or the list has not loaded.
 */
export const shownProfile = (choices: ProfileChoices, picked: string | null, home: boolean, own?: EnvironmentSessionDefaults): string | null => {
  if (choices.kind !== "ready") return null;
  const offered = picked !== null && choices.options.some((option) => option.value === picked);
  return offered ? picked : (untouchedOption(choices, home, own)?.value ?? NATIVE);
};

/**
 * The `harness` a new session is created with: the shown profile once the user picked one for
 * this session, else none. An untouched picker sends nothing, so the daemon applies the
 * environment's default itself and, when that cannot run (an environment turned Ratio off, a profile
 * that no longer resolves), starts the native loop with its own notice instead of refusing.
 */
export const harnessToSend = (choices: ProfileChoices, picked: string | null, home: boolean, own?: EnvironmentSessionDefaults): string | null =>
  picked === null ? null : shownProfile(choices, picked, home, own);

/** Whether the user's `harness.select` names something the picker does not offer (a package without `@turn`, a path). */
export const defaultUnavailable = (choices: ProfileChoices): boolean =>
  choices.kind === "ready" && choices.select.trim() !== NATIVE && defaultOption(choices) === null;

/** The name a session's pinned harness is shown under, or null for the native loop or a daemon that does not say. */
export const activeProfile = (harness: HarnessInfo | null | undefined): string | null =>
  !harness || harness.name === NATIVE ? null : profileLabel(harness.profile ?? harness.name);

/** The `harness` a session started with this spec reports until the daemon's summary arrives. */
export const pinnedHarness = (spec: string | null): HarnessInfo | undefined =>
  spec === null ? undefined : { name: spec };

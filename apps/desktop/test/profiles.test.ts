// The Ratio profile picker's choices (src/sessions/profiles.ts, PROFILE-PICK): only packages that
// can be a session's root are offered, plus native; an untouched picker shows the environment's default; with
// Ratio off nothing is offered or sent; the open session names the profile the daemon pinned.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { HarnessPackage, HarnessesListResult } from "@imperium/protocol";

import { activeProfile, defaultUnavailable, harnessToSend, profileChoices, profileLabel, shownProfile, type ProfileChoices } from "../src/sessions/profiles.ts";

const pkg = (name: string, extra: Partial<HarnessPackage> = {}): HarnessPackage => ({
  name,
  version: "0.1.0",
  source: "user (shipped)",
  path: null,
  hash: null,
  closure_hash: null,
  has_turn: true,
  diagnostics: null,
  offered: false,
  active: true,
  ...extra,
});

/** What `harnesses.list` reports on a fresh install: the shipped packages and their built-in profiles. */
const shipped = (extra: Partial<HarnessesListResult> = {}): HarnessesListResult => ({
  packages: [
    pkg("user:aedile", { has_turn: false }),
    pkg("user:apparitor", { has_turn: false }),
    pkg("user:consul", { offered: true }),
    pkg("user:emperor"),
    pkg("user:quaestor", { has_turn: false }),
  ],
  profiles: ["consul", "emperor"].map((name) => ({
    name,
    description: `Runs the ${name} Ratio harness that Imperium ships.`,
    harness: `ratio:user:${name}`,
    origin: "builtin",
    settings: [],
  })),
  enabled: true,
  select: "native",
  ...extra,
});

const ready = (choices: ProfileChoices) => {
  assert.equal(choices.kind, "ready");
  return choices as Extract<ProfileChoices, { kind: "ready" }>;
};

test("the picker offers native and the packages that can run a session, by name", () => {
  const { options } = ready(profileChoices(shipped()));
  assert.deepEqual(
    options.map((option) => [option.value, option.label]),
    [
      ["native", "Native"],
      ["consul", "Consul"],
      ["emperor", "Emperor"],
    ],
  );
  // The shipped profile's description, not a made-up one.
  assert.equal(options[2]?.description, "Runs the emperor Ratio harness that Imperium ships.");
});

test("Aedile, Apparitor and Quaestor have no @turn entry and are never offered", () => {
  const labels = ready(profileChoices(shipped())).options.flatMap((option) => [option.label, ...option.aliases]);
  for (const name of ["aedile", "apparitor", "quaestor", "Aedile", "Apparitor", "Quaestor", "user:aedile", "user:apparitor", "user:quaestor"]) {
    assert.ok(!labels.includes(name), name);
  }
});

test("an inactive or broken package is left out, and harness.offered is not a filter", () => {
  const list = shipped({
    packages: [
      pkg("user:consul", { active: false, source: "user (shipped)" }),
      pkg("user:consul", { source: "user", version: "0.2.0" }),
      pkg("user:broken", { diagnostics: "main.ratio:3: unknown name" }),
      pkg("user:mine", { offered: false }),
    ],
    profiles: [],
  });
  const { options } = ready(profileChoices(list));
  assert.deepEqual(
    options.map((option) => [option.value, option.description]),
    [
      ["native", "Imperium's own agent loop, without a Ratio profile"],
      ["user:consul", "user · 0.2.0"],
      ["user:mine", "user (shipped) · 0.1.0"],
    ],
  );
});

test("an untouched picker shows what the environment's default runs: chat in Home, the code harness elsewhere", () => {
  const std = shipped({ packages: [pkg("std:default", { source: "std" }), pkg("user:emperor")] });
  const unset = profileChoices(std);
  assert.equal(shownProfile(unset, null, true), "native");
  assert.equal(shownProfile(unset, null, false), "std:default");
  const emperor = profileChoices({ ...std, select: "emperor" });
  assert.equal(shownProfile(emperor, null, true), "native");
  assert.equal(shownProfile(emperor, null, false), "emperor");
  // Untouched still sends nothing, in both; a pick is sent in both.
  for (const home of [true, false]) {
    assert.equal(harnessToSend(emperor, null, home), null);
    assert.equal(harnessToSend(emperor, "emperor", home), "emperor");
  }
});

test("in a custom environment the picker starts on harness.select, by profile, bare or qualified name", () => {
  for (const select of ["emperor", "user:emperor", " emperor "]) {
    assert.equal(shownProfile(profileChoices(shipped({ select })), null, false), "emperor", select);
  }
  assert.equal(shownProfile(profileChoices(shipped()), null, false), "native");
});

test("a pick for this session wins over the default while it is offered", () => {
  const choices = profileChoices(shipped({ select: "consul" }));
  assert.equal(shownProfile(choices, "emperor", false), "emperor");
  // A pick the daemon no longer offers falls back to the default.
  assert.equal(shownProfile(choices, "user:gone", false), "consul");
});

test("a default that cannot run a session falls back to native and says so", () => {
  const choices = profileChoices(shipped({ select: "aedile" }));
  assert.equal(shownProfile(choices, null, false), "native");
  assert.equal(defaultUnavailable(choices), true);
  assert.equal(defaultUnavailable(profileChoices(shipped({ select: "emperor" }))), false);
  assert.equal(defaultUnavailable(profileChoices(shipped())), false);
});

test("with ratio.enabled false nothing is offered and no harness is sent", () => {
  const choices = profileChoices(shipped({ enabled: false, select: "emperor" }));
  assert.deepEqual(choices, { kind: "off" });
  assert.equal(shownProfile(choices, "emperor", false), null);
});

test("while loading, or on a daemon without profiles, no harness is sent", () => {
  assert.equal(shownProfile({ kind: "loading" }, "emperor", false), null);
  assert.equal(shownProfile({ kind: "unavailable" }, "emperor", false), null);
});

test("the open session names the profile the daemon pinned, and nothing for the native loop", () => {
  assert.equal(activeProfile({ name: "user:emperor", profile: "emperor", source: "user (shipped)" }), "Emperor");
  assert.equal(activeProfile({ name: "user:consul" }), "Consul");
  assert.equal(activeProfile({ name: "native" }), null);
  assert.equal(activeProfile(undefined), null);
  assert.equal(profileLabel("std:default"), "Default");
});

test("an untouched picker sends no harness, so the daemon applies the default and degrades on its own", () => {
  const choices = profileChoices(shipped({ select: "emperor" }));
  // Shown on Emperor, but not sent: an environment that turned Ratio off still gets a session.
  assert.equal(shownProfile(choices, null, false), "emperor");
  assert.equal(harnessToSend(choices, null, false), null);
  // A pick is sent, the default included when the user picked it.
  assert.equal(harnessToSend(choices, "consul", false), "consul");
  assert.equal(harnessToSend(choices, "emperor", false), "emperor");
  assert.equal(harnessToSend(choices, "native", false), "native");
  // Never a value the picker does not offer, and nothing while Ratio is off.
  assert.equal(harnessToSend(choices, "aedile", false), "emperor");
  assert.equal(harnessToSend({ kind: "off" }, "consul", false), null);
});

test("every offered profile has a description, with or without a profile naming its package", () => {
  for (const choices of [shipped(), shipped({ profiles: [] })]) {
    const options = ready(profileChoices(choices)).options;
    assert.ok(options.length > 1);
    for (const option of options) assert.ok(option.description.length > 0, option.value);
  }
});

test("an environment's own mode and profile decide what an untouched picker starts on", () => {
  const choices = profileChoices(shipped({ select: "emperor" }));
  assert.equal(shownProfile(choices, null, false, { mode: "code", profile: "consul" }), "consul", "over harness.select");
  assert.equal(shownProfile(choices, null, true, { mode: "code", profile: "consul" }), "consul", "over Home's chat");
  assert.equal(shownProfile(choices, null, false, { mode: "chat", profile: "consul" }), "native", "chat is the native loop");
  assert.equal(shownProfile(choices, null, false, { profile: "consul" }), "consul");
  assert.equal(shownProfile(choices, null, false, {}), "emperor", "nothing named follows Settings");
  assert.equal(shownProfile(choices, "emperor", false, { mode: "code", profile: "consul" }), "emperor", "a pick wins");
  assert.equal(harnessToSend(choices, null, false, { mode: "code", profile: "consul" }), null, "untouched sends nothing");
});

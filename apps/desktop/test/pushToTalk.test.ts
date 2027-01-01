// The user-chosen push-to-talk key: recording a combination, saving it, and refusing one that
// sending or a shortcut already uses. Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { isPttPress, isPttRelease } from "../src/sessions/voice.ts";
import { DEFAULT_PTT_KEY, choosePttKey, chordFromEvent, pttChord, pttEvent, savedPttKey } from "../src/settings/shortcuts.ts";

const event = (init: { key?: string; code?: string; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; shiftKey?: boolean }) => ({
  key: "",
  code: "",
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  ...init,
});

/** What Settings does with a keypress, then what a later load makes of the saved value. */
function record(pressed: ReturnType<typeof event>): string {
  const chord = chordFromEvent(pttEvent(pressed));
  assert.ok(chord);
  const choice = choosePttKey({}, chord);
  assert.ok(choice.ok, choice.ok ? "" : choice.error);
  return savedPttKey(JSON.parse(JSON.stringify({ pushToTalkKey: choice.value })).pushToTalkKey);
}

test("a combination outside the old fixed list is saved and holding it records", () => {
  const pressed = event({ key: "J", code: "KeyJ", ctrlKey: true, shiftKey: true });
  const saved = record(pressed);
  assert.equal(saved, "Ctrl+Shift+J");
  assert.equal(isPttPress(pressed, saved), true);
  assert.equal(isPttPress(event({ key: "J", code: "KeyJ", metaKey: true, shiftKey: true }), saved), true, "Cmd on macOS");
  assert.equal(isPttPress(event({ key: "j", code: "KeyJ", ctrlKey: true }), saved), false);
  assert.equal(isPttPress(event({ key: " ", code: "Space", ctrlKey: true }), saved), false, "the old key no longer records");
  for (const released of [{ key: "j", code: "KeyJ" }, { key: "Control" }, { key: "Shift" }]) {
    assert.equal(isPttRelease(event(released), saved), true, released.key);
  }
  assert.equal(isPttRelease(event({ key: "Alt" }), saved), false);
  assert.equal(isPttRelease(event({ key: "a", code: "KeyA" }), saved), false);
});

test("a function key alone records, and Space is the space bar whatever it types", () => {
  const f9 = event({ key: "F9", code: "F9" });
  assert.equal(record(f9), "F9");
  assert.equal(isPttPress(f9, "F9"), true);
  assert.equal(isPttRelease(f9, "F9"), true);
  const altSpace = event({ key: "\u00a0", code: "Space", altKey: true });
  assert.equal(record(altSpace), "Alt+Space");
  assert.equal(isPttPress(altSpace, "Alt+Space"), true);
});

test("sending and another shortcut are refused with the conflict named, so nothing is saved", () => {
  const refused = (chord: string, overrides = {}) => {
    const choice = choosePttKey(overrides, chord);
    assert.equal(choice.ok, false, chord);
    assert.equal("value" in choice, false, "a refusal carries no value to save");
    return choice.ok ? "" : choice.error;
  };
  for (const chord of ["Enter", "Mod+Enter", "Mod+Shift+Enter", "Alt+Enter"]) {
    assert.match(refused(chord), /used by sending a message/, chord);
  }
  assert.match(refused("Mod+K"), /Ctrl\+K is already used by the Command palette shortcut/);
  assert.deepEqual(choosePttKey({}, "F6"), { ok: true, value: "F6" });
  assert.match(refused("Mod+Shift+J", { "palette.toggle": "Mod+Shift+J" }), /Command palette shortcut/);
  // A rebound shortcut's default stays its own, so its Reset cannot make two uses of one key.
  assert.match(refused("Mod+K", { "palette.toggle": "Mod+Shift+J" }), /default of the Command palette shortcut/);
  assert.match(refused("Mod+C"), /text editing/);
  assert.match(refused("J"), /Hold Ctrl/);
});

test("a saved value that is not a usable key falls back to the default", () => {
  assert.equal(savedPttKey("off"), "off");
  for (const kept of ["Ctrl+Space", "Alt+Space", "Ctrl+Shift+Space", "F8"]) assert.equal(savedPttKey(kept), kept);
  for (const odd of ["", "J", "Ctrl+", "Hyper+J", 3, null, undefined, {}]) {
    assert.equal(savedPttKey(odd), DEFAULT_PTT_KEY, String(odd));
  }
  assert.equal(pttChord("off"), null);
  assert.equal(isPttPress(event({ code: "Space", ctrlKey: true }), "off"), false);
});

test("Settings saves only an accepted choice, and loading keeps it", () => {
  const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  assert.match(source("../src/settings/PushToTalkRow.tsx"), /if \(!choice\.ok\) \{\s*setMessage\(choice\.error\);\s*return false;\s*\}\s*onChange\(\{ \.\.\.settings, pushToTalkKey: choice\.value \}\)/);
  assert.match(source("../src/settings/settings.ts"), /savedPttKey\(merged\.pushToTalkKey\)/);
});

// The Settings sidebar: its groups and entries in order, every section reachable, the runtime
// sections, and where the keys that moved are now.

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
// fields.ts and settings.ts import their neighbours without an extension, as Vite allows.
register(
  `data:text/javascript,${encodeURIComponent(`export async function resolve(specifier, context, next) {
    try { return await next(specifier, context); } catch (error) {
      if (!specifier.startsWith(".")) throw error;
      for (const end of [".ts", ".tsx", "/index.ts"]) { try { return await next(specifier + end, context); } catch {} }
      throw error;
    }
  }`)}`,
);
const { paneOf, SECTION_ICONS, SECTION_PANES, PREFIX_PANES, SETTINGS_PAGES, SETTINGS_SECTIONS, settingsPages } = await import("../src/settings/sections.ts");
const { FIELDS } = await import("../src/settings/fields.ts");
const { installedPanes, runtimeShown, RUNTIMES } = await import("../src/settings/runtimesPresent.ts");
const { DEFAULT_SETTINGS, loadSettings, reservedChords } = await import("../src/settings/settings.ts");
const { APP_SCALE_CHORDS, normalizeChord } = await import("../src/settings/shortcuts.ts");
const { getDoc, setDoc } = await import("../src/shared/store.ts");

test("the sidebar has these groups and entries, in this order, and no group over nine", () => {
  const groups = new Map<string, string[]>();
  for (const page of SETTINGS_PAGES) groups.set(page.group, [...(groups.get(page.group) ?? []), page.label]);
  assert.deepEqual(
    [...groups],
    [
      ["App", ["General", "Appearance", "Panels", "Notifications", "Keyboard", "Editor", "Speech", "Pets", "Mods"]],
      ["Account", ["Imperium Cloud", "Devices", "Team"]],
      ["Agents", ["Agents and workflow", "Personality", "Knowledge and memory", "Permissions", "Budgets", "Images and video"]],
      ["Models", ["Models", "llama.cpp", "vLLM", "Princeps"]],
      ["Connections", ["Connectors", "Web and search", "GitHub"]],
      ["System", ["Sessions", "Worktrees", "Data and changes", "Daemon", "Self-hosting", "Updates and about"]],
    ],
  );
  for (const [group, entries] of groups) assert.ok(entries.length <= 9, group);
  for (const page of SETTINGS_PAGES) assert.ok(SECTION_ICONS[page.parts[0]], page.label);
});

test("every section id and every daemon setting's pane is on exactly one page", () => {
  const parts = SETTINGS_PAGES.flatMap((page) => page.parts);
  assert.deepEqual([...parts].sort(), SETTINGS_SECTIONS.map((section) => section.id).sort());
  for (const pane of [...Object.values(SECTION_PANES), ...Object.values(PREFIX_PANES)]) assert.ok(parts.includes(pane), pane);
});

test("Devices lists remote and pool and takes its icon from away from home", () => {
  const devices = SETTINGS_PAGES.find((page) => page.label === "Devices");
  assert.deepEqual(devices?.parts, ["remote", "pool"]);
  assert.equal(SECTION_ICONS[devices!.parts[0]], SECTION_ICONS.remote);
});

test("the phone's own network keys are on Self-hosting", { skip: process.env.IMPERIUM_PHONE_TESTS !== "true" }, () => {
  const hosting = SETTINGS_PAGES.find((page) => page.label === "Self-hosting");
  assert.deepEqual(hosting?.parts, ["servers", "api", "config:phone"]);
});

test("the old section ids still name a section on a page", () => {
  const parts = new Set(SETTINGS_PAGES.flatMap((page) => page.parts));
  const old = ["general", "appearance", "chat", "notifications", "panels", "mods", "shortcuts", "editor", "daemon", "updates", "connectors", "remote", "servers", "pool", "permissions", "budgets", "api", "cloud", "agent-changes", "team", "data", "about"];
  const panes = ["agents", "policy", "models", "knowledge", "memory", "workflow", "web", "media", "isolation", "github", "pets", "phone", "sessions", "worktrees"].map((id) => `config:${id}`);
  for (const id of [...old, ...panes]) assert.ok(parts.has(id), id);
});

test("a section that is not available is left out, and so is a page with none", () => {
  const pages = settingsPages((part) => part !== "servers" && part !== "config:web" && part !== "config:phone");
  assert.ok(!pages.some((page) => page.label === "Web and search"));
  assert.deepEqual(pages.find((page) => page.label === "Devices")?.parts, ["remote", "pool"]);
  assert.deepEqual(pages.find((page) => page.label === "Self-hosting")?.parts, ["api"]);
});

test("the push-to-talk and recording keys are Keyboard's alone, and speech and images are apart", () => {
  const pane = (key: string) => paneOf({ key, section: key.split(".")[0] });
  assert.equal(pane("voice.input.key"), "shortcuts");
  assert.equal(pane("voice.input.mode"), "shortcuts");
  assert.equal(pane("voice.input.max_seconds"), "config:media");
  assert.equal(pane("voice.speak.engine"), "config:media");
  assert.equal(pane("media.image.backend"), "config:images");
  assert.equal(pane("runtime.llamacpp.context"), "config:llamacpp");
  assert.equal(pane("runtime.vllm.command"), "config:vllm");
  assert.equal(pane("runtime.cursus.device"), "config:cursus");
  assert.deepEqual(FIELDS.filter((field) => field.key === "pushToTalkKey").map((field) => field.section), ["shortcuts"]);
});

test("every app setting that had a row still has exactly one", () => {
  const had = ["restoreSession", "autoStartDaemon", "theme", "darkPalette", "accent", "transparency", "windowTransparency", "glassTransparency", "windowFrame", "uiScale", "proseScale", "codeScale", "maxProseCh", "density", "proseFont", "reduceMotion", "sendKey", "renderMarkdown", "wrapCode", "autoScroll", "pushToTalkKey", "soundOnApproval", "soundOnFinish", "titleBadge", "notifyOnlyInBackground", "notifyApproval", "notifyFinished", "notifyFailed", "notifyBudget", "notifyDownload", "notifyUpdate", "notifyInitiative"];
  const keys = FIELDS.map((field) => field.key as string);
  for (const key of had) assert.equal(keys.filter((each) => each === key).length, 1, key);
  // One Background row, under darkPalette, serves both themes.
  assert.equal(keys.filter((each) => each === "lightPalette").length, 0);
});

test("a runtime's section shows while it is installed or the user set one of its keys", () => {
  const installed = installedPanes({ installed: true }, { managed: undefined as never }, { installed: false });
  assert.deepEqual([...installed], ["config:llamacpp"]);
  assert.deepEqual([...installedPanes(null, null, null)], []);
  const [llamacpp, vllm] = RUNTIMES;
  const untouched = [{ key: "runtime.vllm.command", source: "default" }];
  assert.ok(runtimeShown(llamacpp, installed, untouched));
  assert.ok(!runtimeShown(vllm, installed, untouched));
  assert.ok(runtimeShown(vllm, installed, [{ key: "runtime.vllm.command", source: "user" }]));
  assert.ok(runtimeShown(vllm, null, [{ key: "runtime.vllm.command", source: "env" }]));
});

test("the transcript view defaults to normal, also for a value this version does not know", () => {
  assert.equal(DEFAULT_SETTINGS.transcriptView, "normal");
  // The settings document saves through `window`, which node lacks.
  Object.defineProperty(globalThis, "window", { configurable: true, value: { setTimeout: () => 0, clearTimeout: () => undefined } });
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => null, setItem: () => undefined, removeItem: () => undefined } });
  setDoc("settings", { transcriptView: "loud" });
  assert.equal(loadSettings().transcriptView, "normal");
  setDoc("settings", { transcriptView: "verbose" });
  assert.equal(loadSettings().transcriptView, "verbose");
});

test("app scale keys are reserved and old shortcut or push-to-talk collisions reset on load", () => {
  Object.defineProperty(globalThis, "window", { configurable: true, value: { setTimeout: () => 0, clearTimeout: () => undefined } });
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => null, setItem: () => undefined, removeItem: () => undefined } });
  const reserved = reservedChords(DEFAULT_SETTINGS);
  for (const chord of APP_SCALE_CHORDS) {
    assert.ok(reserved.some((candidate) => normalizeChord(candidate) === normalizeChord(chord)), chord);
    setDoc("settings", { shortcuts: { "editor.save": chord } });
    assert.equal(loadSettings().shortcuts["editor.save"], undefined, chord);
    assert.deepEqual(getDoc<{ shortcuts: Record<string, string> }>("settings")?.shortcuts, {}, chord);
  }
  setDoc("settings", { pushToTalkKey: "Ctrl+0" });
  assert.equal(loadSettings().pushToTalkKey, DEFAULT_SETTINGS.pushToTalkKey);
  assert.equal(getDoc<{ pushToTalkKey: string }>("settings")?.pushToTalkKey, DEFAULT_SETTINGS.pushToTalkKey);
});

// The Settings rework's models (UX-REWORK/settings-1): unsaved drafts (pendingEdits.ts), the
// permission modes' one vocabulary (permissionModes.ts, configOptions.ts), and the sub-headings of
// the long panes (configGroups.ts). The window's behaviour is in e2e/settings.spec.ts.
// Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { enumOptions, humanize, optionLabel } from "../src/settings/configOptions.ts";
import { groupEntries, groupOf } from "../src/settings/configGroups.ts";
import { pendingNames, saveAll, withEdit, type PendingEdits } from "../src/settings/pendingEdits.ts";
import { PERMISSION_MODES, permissionModeLabel } from "../src/settings/permissionModes.ts";
import { HIDDEN_KEYS, paneOf } from "../src/settings/sections.ts";

const edit = (label: string, saves = true) => ({ label, save: () => Promise.resolve(saves) });

test("drafts are added, replaced and withdrawn; withdrawing a missing one changes nothing", () => {
  const one = withEdit({}, "permissions", edit("Permissions"));
  const two = withEdit(one, "budgets", edit("Budgets"));
  assert.deepEqual(Object.keys(two), ["permissions", "budgets"]);
  assert.equal(withEdit(two, "api", null), two);
  assert.deepEqual(Object.keys(withEdit(two, "permissions", null)), ["budgets"]);
});

test("the question names the panes with drafts", () => {
  assert.equal(pendingNames({}), "");
  assert.equal(pendingNames({ permissions: edit("Permissions") }), "Permissions");
  assert.equal(pendingNames({ permissions: edit("Permissions"), budgets: edit("Budgets") }), "Permissions and Budgets");
  assert.equal(pendingNames({ a: edit("A"), b: edit("B"), c: edit("C") }), "A, B and C");
});

test("saving every draft reports the panes that failed, a thrown save included", async () => {
  const edits: PendingEdits = {
    permissions: edit("Permissions"),
    budgets: edit("Budgets", false),
    api: { label: "API", save: () => Promise.reject(new Error("refused")) },
  };
  assert.deepEqual(await saveAll(edits), ["budgets", "api"]);
  assert.deepEqual(await saveAll({ permissions: edit("Permissions") }), []);
});

test("Settings lists the permission modes with the footer's names, in its order, the default marked", () => {
  // The daemon's own choices, read from the registry, so a mode it does not offer fails here.
  const table = readFileSync(new URL("../../../crates/imperium-config/src/registry/table.rs", import.meta.url), "utf8");
  const offered = /choice\("permissions\.mode", "Permission mode", &\[([^\]]*)\]/.exec(table)?.[1] ?? "";
  const options = enumOptions({
    key: "permissions.mode",
    options: [...offered.matchAll(/"([a-z_]+)"/g)].map((match) => match[1]),
    default: "default",
  } as Parameters<typeof enumOptions>[0]);
  assert.deepEqual(
    options.map((option) => option.label),
    PERMISSION_MODES.map((mode) => mode.label),
  );
  const byRules = options.find((option) => option.value === "default");
  assert.equal(byRules?.label, "Ask by rules");
  assert.match(byRules?.description ?? "", /^Default\. Writes and commands ask unless a rule allows them$/);
  assert.equal(optionLabel("permissions.mode", "ask"), "Ask every time");
  assert.equal(permissionModeLabel("accept_edits"), "Accept edits");
});

test("the footer's mode picker takes its names from the same list", () => {
  const footer = readFileSync(new URL("../src/panels/ModelSelect.tsx", import.meta.url), "utf8");
  assert.match(footer, /from "\.\.\/settings\/permissionModes\.ts"/);
  assert.doesNotMatch(footer, /label: "Ask every time"/);
});

test("enum values read as words: short ones are capitalised and names keep their spelling", () => {
  assert.equal(humanize("ask"), "Ask");
  assert.equal(humanize("off"), "Off");
  assert.equal(humanize("wait_for_reset"), "Wait for reset");
  assert.equal(humanize("on-request"), "On request");
  assert.equal(humanize("cpu"), "CPU");
  assert.equal(humanize("rocm"), "ROCm");
  assert.equal(humanize("cuda12"), "CUDA 12");
  assert.equal(humanize("q8_0"), "q8_0");
});

test("Agents and Models get sub-headings in their keys' order; a pane of one group gets none", () => {
  const keys = (list: string[]) => list.map((key) => ({ key }));
  const agents = groupEntries(keys(["agents.max_steps", "harness.hints", "ratio.enabled", "harness.select", "escalation.profile", "agents.loop_window"]), "Agents");
  assert.deepEqual(
    agents.map((group) => [group.heading, group.entries.map((entry) => entry.key)]),
    [
      ["Agent loop", ["agents.max_steps", "agents.loop_window"]],
      ["Small-model aids", ["harness.hints"]],
      ["Ratio profiles", ["ratio.enabled", "harness.select"]],
      ["Escalation", ["escalation.profile"]],
    ],
  );
  assert.equal(groupOf("runtime.vllm.command"), "vLLM");
  assert.equal(groupOf("runtime.llamacpp.context"), "llama.cpp");
  assert.equal(groupOf("permissions.auto.model"), "Auto mode");
  assert.deepEqual(groupEntries(keys(["pets.enabled", "pets.pet"]), "Pets"), [{ heading: null, entries: keys(["pets.enabled", "pets.pet"]) }]);
  assert.deepEqual(groupEntries([], "Pets"), []);
  // Keys no group names join the pane's own heading.
  assert.deepEqual(
    groupEntries(keys(["github.autofix.enabled", "github.session_gh"]), "GitHub").map((group) => group.heading),
    ["Auto-fix", "GitHub"],
  );
});

test("the accept_edits file command switch shows in Permissions, a deprecated key in no pane", () => {
  assert.ok(HIDDEN_KEYS.has("sessions.worktree_dir"));
  assert.equal(paneOf({ key: "permissions.accept_edits_commands", section: "permissions" }), "permissions");
  assert.equal(paneOf({ key: "permissions.mode", section: "permissions" }), "permissions");
});

test("a reset keeps user data, names every key it resets, and counts keys", async () => {
  const { KEPT_BY_RESET, RESET_NAMES, changedKeys, changedNames, resetQuestion, resetSettings } = await import("../src/settings/resetScope.ts");
  // Every key of DEFAULT_SETTINGS a reset changes has a name: a Settings row's label (fields.ts)
  // or RESET_NAMES. (settings.ts and the fields import the app, which node cannot load: read them.)
  const settings = readFileSync(new URL("../src/settings/settings.ts", import.meta.url), "utf8");
  const block = settings.slice(settings.indexOf("export const DEFAULT_SETTINGS"), settings.indexOf("};", settings.indexOf("export const DEFAULT_SETTINGS")));
  const keys = [...block.matchAll(/^\s+([a-zA-Z]+):/gm)].map((match) => match[1]);
  assert.ok(keys.length > 30, `${keys.length} keys`);
  const rows = ["general", "appearance", "chat", "notifications"].map((name) => readFileSync(new URL(`../src/settings/fields/${name}.ts`, import.meta.url), "utf8")).join("\n");
  const fields = new Set([...rows.matchAll(/key: "([a-zA-Z]+)"/g)].map((match) => match[1]));
  for (const key of keys.filter((key) => !KEPT_BY_RESET.has(key))) assert.ok(fields.has(key) || RESET_NAMES[key], `${key} has no name`);
  for (const kept of ["modelMarks", "enabledMods", "tour", "tipsSeen"]) assert.ok(KEPT_BY_RESET.has(kept), kept);

  const defaults = { theme: "system", density: "comfortable", modelMarks: {}, enabledMods: {}, tour: null, tipsSeen: [], shortcuts: {} } as Record<string, unknown>;
  const changed = { ...defaults, theme: "light", modelMarks: { a: "favourite" }, enabledMods: { m: false }, shortcuts: { x: "Ctrl+J" } };
  assert.deepEqual(changedKeys(changed, defaults), ["theme", "shortcuts"]);
  assert.deepEqual(resetSettings(changed, defaults), { ...defaults, modelMarks: { a: "favourite" }, enabledMods: { m: false } });
  const label = (key: string) => (key === "theme" ? "Theme" : undefined);
  assert.equal(changedNames(["theme", "shortcuts"], label), "Theme and Keyboard shortcuts");
  assert.equal(changedNames(["a", "b", "c", "d", "e"], (key) => key.toUpperCase()), "A, B, C and 2 more");
  assert.match(resetQuestion(["theme", "shortcuts"], label), /^2 app settings go back to the default: Theme and Keyboard shortcuts\. Kept: mods you turned on or off, favourite and hidden models/);
  assert.match(resetQuestion(["houseModelsDismissed"], () => undefined), /^1 app setting goes back to the default: Dismissed model suggestions\./);
});

test("closing Settings from outside goes through its guard, or straight on when none is open", async () => {
  const { registerSettingsCloser, requestSettingsClose } = await import("../src/settings/closeGuard.ts");
  const ran: string[] = [];
  requestSettingsClose(() => ran.push("closed with no window"));
  const held: (() => void)[] = [];
  const withdraw = registerSettingsCloser((then) => held.push(then));
  requestSettingsClose(() => ran.push("closed after asking"));
  assert.deepEqual(ran, ["closed with no window"]);
  held[0]();
  assert.deepEqual(ran, ["closed with no window", "closed after asking"]);
  withdraw();
  requestSettingsClose(() => ran.push("again with no window"));
  assert.equal(ran.at(-1), "again with no window");
});

test("Git commit coauthors offer the model default, one application credit or no credit", () => {
  const key = "harness.commit_coauthors";
  const options = enumOptions({
    key,
    options: ["models", "imperium", "off"],
    default: "models",
  } as Parameters<typeof enumOptions>[0]);
  assert.equal(groupOf(key), "Git commits");
  assert.deepEqual(options.map(({ label }) => label), ["Models used", "Imperium", "Off"]);
  assert.match(options[0]?.description ?? "", /^Default/);
  assert.equal(optionLabel(key, "off"), "Off");
});

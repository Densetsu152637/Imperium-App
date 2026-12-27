// The Settings window's pane map (src/settings/sections.ts) over every key in the registry
// (crates/imperium-config/src/registry/table.rs): each key shows in exactly one pane that the sidebar
// has, search finds it, no key is editable from two panes, and the deprecated
// `sessions.worktree_dir` shows nowhere while the registry (and so `imperium config set`) keeps it.
// Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { API_SECTION, APP_SECTIONS, BUDGETS_SECTION, CONFIG_SECTIONS, HIDDEN_KEYS, PERMISSIONS_SECTION, POOL_SECTION, SECTION_ICONS, SETTINGS_SECTIONS, TAIL_SECTIONS, paneEntries, paneOf, searchEntries } from "../src/settings/sections.ts";

const root = fileURLToPath(new URL("../../..", import.meta.url));

type Entry = { key: string; section: string; label: string; description: string };

/** Every row of the registry's SETTINGS table, as config.describe would list it. */
function registry(): Entry[] {
  const source = readFileSync(join(root, "crates/imperium-config/src/registry/table.rs"), "utf8");
  const table = source.slice(source.indexOf("pub static SETTINGS"));
  const rows = [...table.matchAll(/\b(?:def|choice)\("([a-z0-9_.]+)", "([^"]+)",/g)];
  return rows.map(([, key, label]) => ({ key, label, section: key.split(".")[0], description: "" }));
}

const SIDEBAR = new Set([
  ...Object.keys(CONFIG_SECTIONS).map((id) => `config:${id}`),
  ...[...APP_SECTIONS, PERMISSIONS_SECTION, BUDGETS_SECTION, API_SECTION, POOL_SECTION, ...TAIL_SECTIONS].map((section) => section.id),
]);

test("the registry fixture is the whole table", () => {
  const entries = registry();
  assert.ok(entries.length > 200, `${entries.length} keys`);
  assert.equal(new Set(entries.map((entry) => entry.key)).size, entries.length);
});

test("every registry key shows in exactly one pane the sidebar has, and search finds it", () => {
  const entries = registry();
  for (const entry of entries) {
    if (HIDDEN_KEYS.has(entry.key)) continue;
    const pane = paneOf(entry);
    assert.ok(pane, `${entry.key} reaches no pane`);
    assert.ok(SIDEBAR.has(pane), `${entry.key} maps to ${pane}, which the sidebar does not have`);
    const holding = [...SIDEBAR].filter((id) => paneEntries(entries, id).some((shown) => shown.key === entry.key));
    assert.deepEqual(holding, [pane], entry.key);
    assert.ok(searchEntries(entries, entry.key).some((found) => found.key === entry.key), `search for ${entry.key}`);
  }
});

test("the deprecated worktree folder is in the registry but shows in no pane and no search", () => {
  const entries = registry();
  assert.ok(entries.some((entry) => entry.key === "sessions.worktree_dir"), "config set still takes it");
  const legacy = entries.find((entry) => entry.key === "sessions.worktree_dir")!;
  assert.equal(paneOf(legacy), undefined);
  assert.ok(![...SIDEBAR].some((id) => paneEntries(entries, id).includes(legacy)));
  assert.deepEqual(
    searchEntries(entries, "sessions.worktree_dir").map((entry) => entry.key),
    [],
  );
});

test("connectors, daemon and knowledge keys each have one home", () => {
  const entries = registry();
  for (const entry of entries.filter((entry) => entry.section === "mcp" || entry.section === "extensions")) {
    assert.equal(paneOf(entry), "connectors", entry.key);
  }
  for (const entry of entries.filter((entry) => entry.section === "daemon")) {
    assert.equal(paneOf(entry), "daemon", entry.key);
  }
  assert.equal(paneOf({ key: "routing.knowledge_model", section: "routing" }), "config:knowledge");
  assert.equal(paneOf({ key: "routing.prefer", section: "routing" }), "config:models");
  for (const gone of ["config:mcp", "config:extensions", "config:daemon", "config:routing", "config:runtime", "config:hardware"]) {
    assert.ok(!SIDEBAR.has(gone), gone);
    assert.ok(!SETTINGS_SECTIONS.some((section) => section.id === gone), gone);
  }
  // The auto-start option sits with the rest of the daemon's settings.
  // (fields.ts imports the app settings, which node cannot load here, so its text is read.)
  const fields = readFileSync(join(root, "apps/desktop/src/settings/fields.ts"), "utf8");
  assert.match(fields, /key: "autoStartDaemon",\s+section: "daemon",/);
  for (const id of Object.keys(CONFIG_SECTIONS)) assert.ok(SECTION_ICONS[`config:${id}`], id);
});

test("search finds a key by the label of the pane it moved to", () => {
  const entries = registry();
  const found = searchEntries(entries, "knowledge").map((entry) => entry.key);
  assert.ok(found.includes("routing.knowledge_model"), found.join(", "));
});

test("the two download-folder labels match", () => {
  const labels = registry()
    .filter((entry) => entry.key === "models.download_dir" || entry.key === "web.download_dir")
    .map((entry) => entry.label);
  assert.equal(labels.length, 2);
  assert.ok(labels.every((label) => / downloads folder$/.test(label)), labels.join(" / "));
});

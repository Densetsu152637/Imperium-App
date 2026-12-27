// The Settings sidebar: four groups, at most 16 entries, and every section reachable.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { SECTION_ICONS, SECTION_PANES, SETTINGS_PAGES, SETTINGS_SECTIONS, settingsPages } from "../src/settings/sections.ts";

test("the sidebar has four groups and at most 16 entries", () => {
  assert.deepEqual([...new Set(SETTINGS_PAGES.map((page) => page.group))], ["App", "Agents", "Connections", "System"]);
  assert.ok(SETTINGS_PAGES.length <= 16);
  for (const page of SETTINGS_PAGES) assert.ok(SECTION_ICONS[page.parts[0]], page.label);
});

test("every section id and every daemon setting's pane is on exactly one page", () => {
  const parts = SETTINGS_PAGES.flatMap((page) => page.parts);
  assert.deepEqual([...parts].sort(), SETTINGS_SECTIONS.map((section) => section.id).sort());
  for (const pane of Object.values(SECTION_PANES)) assert.ok(parts.includes(pane), pane);
});

test("a section that is not available is left out, and so is a page with none", () => {
  const pages = settingsPages((part) => part !== "servers" && !part.startsWith("config:web") && part !== "config:github");
  assert.ok(!pages.some((page) => page.label === "Web and GitHub"));
  assert.deepEqual(pages.find((page) => page.label === "Phone, servers and API")?.parts, ["config:phone", "api"]);
});

test("the settings panes use no native title tooltips", () => {
  const folder = new URL("../src/settings/", import.meta.url);
  for (const name of readdirSync(folder).filter((file) => file.endsWith(".tsx"))) {
    const source = readFileSync(new URL(name, folder), "utf8");
    assert.doesNotMatch(source, /<(button|span|div|input|a|label|code)\b[^>]*\stitle=/, name);
  }
});

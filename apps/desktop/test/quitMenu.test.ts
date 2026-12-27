// On macOS the default menu's Quit ends the process without asking any window, so the app
// replaces it (src-tauri/src/quit_menu.rs); the behaviour itself needs a Mac.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (file: string) => readFileSync(new URL(`../src-tauri/src/${file}`, import.meta.url), "utf8");

test("the app is built with the Quit that closes the main window", () => {
  assert.ok(read("main.rs").includes("quit_menu::install(tauri::Builder::default())"));
  const menu = read("quit_menu.rs");
  assert.ok(menu.includes('Some("Cmd+Q")') && menu.includes("main.close()"));
});

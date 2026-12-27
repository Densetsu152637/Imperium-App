// Unsaved editor text lives only in a window's page: closing must reach the page's question
// (src/editor/CloseGuard.tsx) before anything ends the process.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (file: string) => readFileSync(new URL(`../${file}`, import.meta.url), "utf8").replaceAll("\r\n", "\n");

test("the app exits only once the main window is destroyed, never on a close request", () => {
  const main = read("src-tauri/src/main.rs");
  const events = main.slice(main.indexOf("fn on_window_event"), main.indexOf("pub(crate) fn context"));
  assert.match(events, /"main" && matches!\(event, tauri::WindowEvent::Destroyed\) \{\n\s*window\.app_handle\(\)\.exit\(0\)/);
  assert.doesNotMatch(events, /CloseRequested/);
});

test("both kinds of window hold a close request and ask", () => {
  assert.match(read("src/editor/CloseGuard.tsx"), /onCloseRequested\(\(event\) => \{\n\s*event\.preventDefault\(\);\n\s*void ask\(/);
  assert.match(read("src/app/view/MainWindow.tsx"), /<CloseGuard main \/>/);
  assert.match(read("src/layout/PanelWindow.tsx"), /<CloseGuard main=\{false\} onClose=\{reportDocked\} \/>/);
});

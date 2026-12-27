import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

const styles = new URL("../src/styles/", import.meta.url);
const sheets = readdirSync(styles).map((name) => readFileSync(new URL(name, styles), "utf8"));
const page = readFileSync(new URL("../../../crates/imperium-core/src/phone.html", import.meta.url), "utf8");

const COLOUR = /#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch)\(/;

test("the phone's styles hold no colour of their own", () => {
  for (const sheet of sheets) assert.doesNotMatch(sheet.replace(/\/\*[\s\S]*?\*\//g, ""), COLOUR);
});

test("under a coarse pointer every control takes the touch floor, and none needs hover", () => {
  const all = sheets.join("\n");
  const coarse = all.slice(all.indexOf("@media (pointer: coarse)"));
  for (const selector of ["button", "input", "select", "summary", "a {", "[role=\"switch\"]"]) {
    assert.ok(coarse.includes(selector), selector);
  }
  assert.ok(coarse.includes("min-height: var(--touch-min)"));
  assert.ok(coarse.includes("min-width: var(--touch-min)"));
  assert.doesNotMatch(all, /:hover[^{]*\{[^}]*(?:display|visibility|opacity)\s*:/);
});

test("the browser page is navy and white in light and dark", () => {
  assert.match(page, /--accent: #2a1a66/);
  assert.match(page, /--accent: #ffffff/);
  assert.doesNotMatch(page, /#b45309|#f59e0b/i);
});

// Every method a component sends as the user must be one the app's command makes: it refuses the
// rest, so the control would never work.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const src = fileURLToPath(new URL("../src", import.meta.url));

test("each call made as the user is listed in runtime_call.rs", () => {
  const rust = readFileSync(fileURLToPath(new URL("../src-tauri/src/runtime_call.rs", import.meta.url)), "utf8");
  const start = rust.indexOf("const METHODS");
  const listed = new Set([...rust.slice(start, rust.indexOf("];", start)).matchAll(/"([^"]+)"/g)].map((match) => match[1]));
  const missing: string[] = [];
  for (const name of readdirSync(src, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(name)) continue;
    const text = readFileSync(join(src, name), "utf8");
    for (const match of text.matchAll(/(?:userCaller|wideningCaller\([^()]*\))\s*\.call(?:<[^(]*>)?\(\s*"([^"]+)"/g)) {
      if (match[1] !== "config.set" && !listed.has(match[1])) missing.push(`${name}: ${match[1]}`);
    }
  }
  assert.deepEqual(missing, []);
});

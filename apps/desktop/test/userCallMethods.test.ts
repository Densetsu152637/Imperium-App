// Every method the app names on a call made as the user must be one the native command makes
// (src-tauri/src/runtime_call.rs `METHODS`), or the app refuses it itself.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));

/** A call as the user that names its method as a literal. */
const CALLS = [
  /(?:userCaller|wideningCaller\([^()]*(?:\([^()]*\))?[^()]*\))\s*\.call(?:<[^()]*>)?\(\s*"([a-z_.]+)"/g,
  /(?:callAsUser|callGated)(?:<[^()]*>)?\(\s*[\w.]+,\s*"([a-z_.]+)"/g,
];

test("every call made as the user is one the native command makes", () => {
  const rust = readFileSync(new URL("../src-tauri/src/runtime_call.rs", import.meta.url), "utf8");
  const start = rust.indexOf("const METHODS:");
  const block = rust.slice(start, rust.indexOf("];", rust.indexOf("= [", start)));
  const native = new Set([...block.matchAll(/"([a-z_.]+)"/g)].map((found) => found[1]));
  const missing: string[] = [];
  let seen = 0;
  for (const file of readdirSync(SRC, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(file)) continue;
    const source = readFileSync(`${SRC}${file}`, "utf8");
    for (const pattern of CALLS) {
      for (const [, method] of source.matchAll(pattern)) {
        seen += 1;
        // `config.set` is admitted by its key, not by this list.
        if (method !== "config.set" && !native.has(method!)) missing.push(`${method} (${file})`);
      }
    }
  }
  assert.ok(seen > 30, `found only ${seen} calls`);
  assert.deepEqual(missing, []);
});

// The daemon answers these to the user's own process only: a call on the window's own connection
// (`client.call`) is refused on the local daemon.
test("no user-only method is called on the window's own connection", () => {
  const access = readFileSync(new URL("../../../crates/imperium-core/src/rpc/access.rs", import.meta.url), "utf8");
  const start = access.indexOf("USER_ONLY_METHODS: &[&str] = &[");
  const only = new Set([...access.slice(start, access.indexOf("];", start)).matchAll(/"([a-z_.]+)"/g)].map((found) => found[1]!));
  assert.ok(only.has("remote.status") && only.size > 30);
  const direct: string[] = [];
  for (const file of readdirSync(SRC, { recursive: true, encoding: "utf8" })) {
    if (!/\.tsx?$/.test(file)) continue;
    const source = readFileSync(`${SRC}${file}`, "utf8");
    for (const [, method] of source.matchAll(/\bclient\??\s*\.call(?:<[^()]*>)?\(\s*"([a-z_.]+)"/g)) {
      if (only.has(method!)) direct.push(`${method} (${file.replaceAll("\\", "/")})`);
    }
  }
  // The player's default grant; the app hands it `callGated` instead (sessions/useSpeech.ts).
  assert.deepEqual(direct, ["voice.consent_grant (sessions/player.ts)"]);
});

// Every method name the desktop and phone send to the daemon is one the daemon defines, in the
// protocol crate or beside its only server in the core crate: the daemon refuses any other as unknown, and nothing else notices until a user does.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

const root = new URL("../../../", import.meta.url);

function sources(dir: string, extension: RegExp, skip: RegExp | null = null): { path: string; text: string }[] {
  return readdirSync(new URL(dir, root), { recursive: true, encoding: "utf8" })
    .map((name) => name.replaceAll("\\", "/"))
    .filter((name) => extension.test(name) && !skip?.test(name))
    .map((name) => ({ path: dir + name, text: readFileSync(new URL(dir + name, root), "utf8") }));
}

/** `call("a.b")`, `callGated<T>(client, "a.b")`, `wideningCaller(client).call("a.b")` and the like. */
const CALL = /\b\w*[cC]all(?:er|Gated|AsUser)?(?:<[^()]*?>)?\(\s*(?:[\w.?!]+(?:\([^()]*\))?\s*,\s*)?["'`]([a-z_]+\.[A-Za-z0-9_.]+)["'`]/g;

test("every method the desktop and phone call is defined by the daemon", () => {
  // `const NAME: &'static str = "a.b"`, or a `method!` declaration: `method!(Type, "a.b", ...)`,
  // or `method!(... pub Name("a.b"): Params => Result)` with doc comments and attributes before it.
  const DEFINED =
    /(?:const NAME: &'static str =|\bmethod!\(\s*(?:\w+,|(?:(?:\/\/[^\n]*|#\[[^\n]*\])\s+)*pub(?:\([a-z]+\))?\s+\w+\()\s*)\s*"([a-z_]+\.[A-Za-z0-9_.]+)"/g;
  const known = new Set(
    ["crates/imperium-protocol/src/", "crates/imperium-core/src/"]
      .flatMap((dir) => sources(dir, /\.rs$/))
      .flatMap(({ text }) => [...text.matchAll(DEFINED)].map((match) => match[1])),
  );
  // Mods send their own request names (`sessions.list` among them), which are not daemon methods.
  const called = [...sources("apps/desktop/src/", /\.tsx?$/, /^mods\//), ...sources("apps/phone/src/", /\.tsx?$/)].flatMap(({ path, text }) =>
    [...text.matchAll(CALL)].map((match) => ({ path, method: match[1]! })),
  );
  // So a scan or a parse that finds nothing cannot pass.
  assert.ok(known.size > 250, `${known.size} daemon methods read`);
  assert.ok(new Set(called.map((call) => call.method)).size > 150, "too few calls found");
  assert.deepEqual(
    called.filter((call) => !known.has(call.method)).map((call) => `${call.path}: ${call.method}`),
    [],
  );
});

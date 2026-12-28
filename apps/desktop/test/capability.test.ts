import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

test("the page may call the notification commands it uses", () => {
  // src/shared/notify.ts asks, checks and posts; the plugin's injected script checks and posts.
  // `notification:default` covers all of them.
  const page = readFileSync(new URL("../src/shared/notify.ts", import.meta.url), "utf8");
  assert.match(page, /@tauri-apps\/plugin-notification/);
  const capability = JSON.parse(
    readFileSync(new URL("../src-tauri/capabilities/default.json", import.meta.url), "utf8"),
  ) as { permissions: unknown[] };
  assert.ok(capability.permissions.includes("notification:default"));
});

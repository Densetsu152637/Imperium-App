// The reload's allowance must be as narrow as it says: the browser checks rely on every other error failing.

import assert from "node:assert/strict";
import { test } from "node:test";

import { cancelledByReload, reloadPage } from "./reload-errors.ts";

const MESSAGE = "Cannot load blob:http://127.0.0.1:4173/0b6c3a52-6c1e-4a53-9a3e-0a1b2c3d4e5f due to access control checks.";

/** A page whose reload ends when told to. */
function fakePage() {
  const done = { resolve: () => undefined as void };
  const loaded = new Promise<void>((resolve) => {
    done.resolve = resolve;
  });
  return { page: { reload: () => loaded }, done };
}

test("the cancelled blob read is allowed only while the page reloads", async () => {
  const { page, done } = fakePage();
  assert.equal(cancelledByReload(page, "webkit", MESSAGE), false, "before the reload");
  const reloaded = reloadPage(page);
  assert.equal(cancelledByReload(page, "webkit", MESSAGE), true, "during the reload");
  assert.equal(cancelledByReload(page, "webkit", `Error: ${MESSAGE}`), true, "as a page error");
  done.resolve();
  await reloaded;
  assert.equal(cancelledByReload(page, "webkit", MESSAGE), false, "after the reload");
});

test("during a reload nothing else is allowed: another engine, another page, another message", async () => {
  const { page, done } = fakePage();
  const reloaded = reloadPage(page);
  assert.equal(cancelledByReload(page, "chromium", MESSAGE), false);
  assert.equal(cancelledByReload(page, "firefox", MESSAGE), false);
  assert.equal(cancelledByReload(fakePage().page, "webkit", MESSAGE), false);
  assert.equal(cancelledByReload(page, "webkit", "Cannot load http://127.0.0.1:4173/app.js due to access control checks."), false);
  assert.equal(cancelledByReload(page, "webkit", `${MESSAGE} TypeError: undefined is not an object`), false);
  assert.equal(cancelledByReload(page, "webkit", "TypeError: Load failed"), false);
  done.resolve();
  await reloaded;
});

test("a reload that fails ends the allowance too", async () => {
  const page = { reload: () => Promise.reject(new Error("closed")) };
  await assert.rejects(reloadPage(page));
  assert.equal(cancelledByReload(page, "webkit", MESSAGE), false);
});

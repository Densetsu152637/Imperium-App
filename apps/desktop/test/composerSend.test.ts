import { test } from "node:test";
import assert from "node:assert/strict";
import {
  canSend,
  failedDraftsKey,
  NO_CHIPS,
  NO_FAILED_DRAFTS,
  restoreFailedDraft,
  retainFailedDraft,
  type ComposerDraft,
} from "../src/panels/composerSend.ts";
import { createKeptStore } from "../src/sessions/keptDrafts.ts";

const firstDraft: ComposerDraft = {
  text: "hello",
  chips: [{ key: "one", name: "notes.txt", state: "ready" }],
};

test("canSend should allow sending when ready and online", () => {
  assert.equal(canSend(true, false), true);
});

test("canSend should not allow sending when ready but offline", () => {
  assert.equal(canSend(true, true), false);
});

test("canSend should not allow sending when not ready but online", () => {
  assert.equal(canSend(false, false), false);
});

test("canSend should not allow sending when not ready and offline", () => {
  assert.equal(canSend(false, true), false);
});
test("a refused draft returns with its chips to its own empty composer", () => {
  const store = createKeptStore();
  store.write("s2", "another session", "");
  retainFailedDraft(store, "s1", firstDraft);
  assert.equal(store.read("s1", ""), firstDraft.text);
  assert.deepEqual(store.read("s1:chips", NO_CHIPS), firstDraft.chips);
  assert.equal(store.read("s2", ""), "another session");
  assert.deepEqual(store.read("s2:chips", NO_CHIPS), []);
  assert.deepEqual(store.read(failedDraftsKey("s1"), NO_FAILED_DRAFTS), []);
});

test("a newer draft keeps its text and chips while failed drafts remain recoverable in that session", () => {
  const store = createKeptStore();
  const newerChips: ComposerDraft["chips"] = [{ key: "two", name: "figure.png", state: "ready" }];
  const secondFailure = { text: "other failed send", chips: NO_CHIPS };
  store.write("s1", "new text", "");
  store.write("s1:chips", newerChips, NO_CHIPS);
  retainFailedDraft(store, "s1", firstDraft);
  retainFailedDraft(store, "s1", secondFailure);

  assert.equal(restoreFailedDraft(store, "s2"), false);
  assert.equal(restoreFailedDraft(store, "s1"), false);
  assert.equal(store.read("s1", ""), "new text");
  assert.deepEqual(store.read("s1:chips", NO_CHIPS), newerChips);
  assert.deepEqual(store.read(failedDraftsKey("s1"), NO_FAILED_DRAFTS), [firstDraft, secondFailure]);

  store.write("s1", "", "");
  assert.equal(restoreFailedDraft(store, "s1"), false, "a newer attachment alone occupies the composer");
  store.write("s1:chips", NO_CHIPS, NO_CHIPS);
  assert.equal(restoreFailedDraft(store, "s1"), true);
  assert.equal(store.read("s1", ""), firstDraft.text);
  assert.deepEqual(store.read("s1:chips", NO_CHIPS), firstDraft.chips);
  assert.deepEqual(store.read(failedDraftsKey("s1"), NO_FAILED_DRAFTS), [secondFailure]);
});

test("a comment-only failure does not add an empty failed draft", () => {
  const store = createKeptStore();
  store.write("s1", "new text", "");
  retainFailedDraft(store, "s1", { text: "", chips: NO_CHIPS });
  assert.equal(store.read("s1", ""), "new text");
  assert.deepEqual(store.read(failedDraftsKey("s1"), NO_FAILED_DRAFTS), []);
});

test("the Send tooltip names the key Settings → Chat chose (S-03)", async () => {
  const { sendKeyLabel } = await import("../src/panels/composerSend.ts");
  assert.equal(sendKeyLabel("enter"), "Enter");
  assert.equal(sendKeyLabel("mod-enter"), "Ctrl+Enter");
});

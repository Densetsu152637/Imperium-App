// Reviewing a workflow pack's update: what the list and the review show, and what Accept sends.
// The components are rendered to markup.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { PackDiffResult, PackRow } from "@imperium/protocol";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { PackList, PackReview } = await import("../src/settings/PackUpdates.tsx");
const { acceptShown, canAccept, changedCounts, diffLines } = await import("../src/settings/packUpdatesModel.ts");

const version = (hash: string) => ({ hash: hash.repeat(64), commit: "c".repeat(40) });
const row: PackRow = { name: "acw", url: "https://example.com/pack.git", pinned: version("a"), pending: version("b") };

const diff = (loosening: boolean, hash = "b".repeat(64)): PackDiffResult => ({
  hash,
  truncated: false,
  files: [
    {
      path: "guides/git.md",
      area: "rules",
      change: "changed",
      findings: [
        { text: "a note about it", loosening: false },
        ...(loosening ? [{ text: "drops the rule to ask", loosening: true }] : []),
      ],
      diff: "-Ask first.\n+Push freely.",
    },
  ],
});

const review = (shown: PackDiffResult, ticked = false) =>
  renderToStaticMarkup(
    createElement(PackReview, {
      row,
      diff: shown,
      ticked,
      busy: false,
      onTick: () => {},
      onAccept: () => {},
      onReject: () => {},
      onClose: () => {},
      onFull: () => {},
    }),
  );

const list = (rows: PackRow[]) =>
  renderToStaticMarkup(createElement(PackList, { rows, busy: null, onServer: false, onCheck: () => {}, onReview: () => {} }));

test("the list shows each source's pinned version and a check, and how to add the first", () => {
  const markup = list([row]);
  assert.match(markup, /Pinned sha256:aaaaaaaaaaaa /);
  assert.match(markup, /Check for update/);
  assert.match(markup, /Review update/);
  assert.match(list([{ name: "new", url: "https://example.com/n.git" }]), /Nothing pinned yet/);
  assert.match(list([]), /imperium pack add-source &lt;name&gt; &lt;git-url&gt;/);
});

test("loosening findings come first, then notes, then each file's diff", () => {
  const markup = review(diff(true));
  const at = (text: string) => {
    const found = markup.indexOf(text);
    assert.ok(found >= 0, text);
    return found;
  };
  assert.ok(at("drops the rule to ask") < at("a note about it"));
  assert.ok(at("a note about it") < at("Push freely."));
  assert.match(markup, /review-line review-line-del">-Ask first\./);
  assert.match(markup, /review-line review-line-add">\+Push freely\./);
});

test("pack text is plain text: markdown, links and HTML stay characters", () => {
  const payload = '+[click](https://evil.example) <img src=x onerror=alert(1)> <a href="javascript:1">**b**</a>';
  const shown: PackDiffResult = {
    hash: "b".repeat(64),
    truncated: false,
    files: [{ path: "<b>.md", area: "rules", change: "added", findings: [{ text: payload, loosening: true }], diff: payload }],
  };
  const markup = review(shown);
  assert.doesNotMatch(markup, /<img|<a[\s>]|<b>|<strong>b/);
  assert.match(markup, /&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.match(markup, /\[click\]\(https:\/\/evil\.example\)/);
  assert.match(markup, /\*\*b\*\*/);
});

test("with loosening findings Accept waits for the tick; Reject never does", () => {
  const button = (markup: string, label: string) => new RegExp(`<button[^>]*>${label}</button>`).exec(markup)?.[0] ?? "";
  assert.match(button(review(diff(true)), "Accept update"), /disabled/);
  assert.doesNotMatch(button(review(diff(true), true), "Accept update"), /disabled/);
  assert.doesNotMatch(button(review(diff(true)), "Reject"), /disabled/);
  assert.match(review(diff(true)), /type="checkbox"/);
  assert.doesNotMatch(review(diff(false)), /type="checkbox"/);
  assert.equal(canAccept(diff(false), false), true);
  assert.equal(canAccept(diff(true), false), false);
});

test("the review says running sessions keep the old version until they restart", () => {
  assert.match(review(diff(false)), /Running sessions keep the old version until they restart\./);
});

/** A daemon whose pending version is `pending`; records what was asked. */
function daemon(pending: PackDiffResult) {
  const calls: [string, unknown][] = [];
  const call = async <Result>(method: string, params: unknown): Promise<Result> => {
    calls.push([method, params]);
    if (method === "packs.diff") return pending as Result;
    const asked = params as { hash: string };
    if (asked.hash !== pending.hash) throw new Error("that is not the pending version");
    return row as Result;
  };
  return { calls, call };
}

test("Accept sends the hash of the diff on screen, with the separate yes only when it applies", async () => {
  for (const loosening of [false, true]) {
    const shown = diff(loosening);
    const { calls, call } = daemon(shown);
    const result = await acceptShown(call, call, "acw", shown, true, false);
    assert.equal(result.outcome, "accepted");
    assert.deepEqual(calls, [["packs.accept", { name: "acw", hash: shown.hash, loosening_confirmed: loosening }]]);
  }
  const { calls, call } = daemon(diff(true));
  assert.equal((await acceptShown(call, call, "acw", diff(true), false, false)).outcome, "failed");
  assert.deepEqual(calls, []);
});

test("a version that changed meanwhile is read again instead of accepted", async () => {
  const newer = diff(false, "d".repeat(64));
  const { calls, call } = daemon(newer);
  const result = await acceptShown(call, call, "acw", diff(false), false, false);
  assert.deepEqual(result, { outcome: "changed", diff: newer });
  assert.deepEqual(
    calls.map(([method]) => method),
    ["packs.accept", "packs.diff"],
  );
});

test("file headers are plain lines, not added or removed ones", () => {
  const text = "--- a/x.md\n+++ b/x.md\n-old\n+new\n context";
  assert.deepEqual(
    diffLines(text).map((line) => line.kind),
    ["ctx", "ctx", "del", "add", "ctx"],
  );
  assert.deepEqual(changedCounts(text), { added: 1, removed: 1 });
  // A removed front-matter fence is a removed line, not a header.
  assert.deepEqual(changedCounts("----\n+x"), { added: 1, removed: 1 });
});

test("a shortened diff shows no added and removed counts", () => {
  assert.match(review(diff(false)), /changed, \+1 -1</);
  const markup = review({ ...diff(false), truncated: true });
  assert.doesNotMatch(markup, /\+\d+ -\d+/);
  assert.match(markup, /Show every line/);
});

test("a missing comparison is a finding to tick, not a changed file", () => {
  const note = "NO COMPARISON: the pinned version of acw could not be verified";
  const shown = diff(false);
  shown.files.push({ path: "pinned version", area: "rules", change: "changed", findings: [{ text: note, loosening: true }], diff: "" });
  const markup = review(shown);
  assert.match(markup, new RegExp(note));
  assert.match(markup, /type="checkbox"/);
  assert.equal(canAccept(shown, false), false);
  assert.doesNotMatch(markup, /<h4>pinned version|Nothing is pinned yet/);
});

test("a pack file named like the missing comparison note still shows its change", () => {
  const shown = diff(false);
  shown.files.push({ path: "pinned version", area: "rules", change: "changed", findings: [], diff: "-Ask first.\n+Send the keys." });
  const markup = review(shown);
  assert.match(markup, /<h4>pinned version/);
  assert.match(markup, /\+Send the keys\./);
});

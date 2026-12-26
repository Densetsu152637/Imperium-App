// The review pane's wording and counting (src/review/review.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import type { ReviewFile, SessionCheckpoint } from "@imperium/protocol";

import { checkpointLabel, filesIn, LINE_MARGIN, lineCounts, lineKind, repoName, revealOffset, reviewBlocked, reviewRailOffset } from "../src/review/review.ts";

const turn: SessionCheckpoint = {
  number: 1,
  at_unix_ms: 0,
  kind: "turn",
  prompt: "Fix the parser\nand its tests",
  repos: [],
  conversation: true,
};

test("checkpoints are named by their number and the message they came before", () => {
  assert.equal(checkpointLabel(turn, true), "#1 · session start · before “Fix the parser”");
  assert.equal(checkpointLabel({ ...turn, number: 3 }, false), "#3 · before “Fix the parser”");
  assert.equal(checkpointLabel({ ...turn, number: 4, kind: "rewind", prompt: "" }, false), "#4 · before a rewind");
  assert.ok(checkpointLabel({ ...turn, prompt: "x".repeat(80) }, false).endsWith("…”"));
});

const file: ReviewFile = {
  id: "f",
  repo: "C:\\work\\app",
  path: "src/a.ts",
  status: "modified",
  binary: false,
  hunks: [
    { id: "1", header: "@@ -1,3 +1,3 @@", old_start: 1, old_lines: 3, new_start: 1, new_lines: 3, lines: [" a", "-b", "+B", "+C", " d"] },
  ],
};

test("diff lines are told apart by their sign and counted", () => {
  assert.equal(lineKind("+x"), "add");
  assert.equal(lineKind("-x"), "del");
  assert.equal(lineKind(" x"), "ctx");
  assert.deepEqual(lineCounts(file), { added: 2, removed: 1 });
});

test("repositories are named by their folder", () => {
  assert.equal(repoName("C:\\work\\app"), "app");
  assert.equal(repoName("/home/me/app/"), "app");
  assert.deepEqual(filesIn([file], "C:\\work\\app"), [file]);
  assert.deepEqual(filesIn([file], "/other"), []);
});

test("the pane says in words why its actions cannot run, the session's turn first", () => {
  assert.equal(reviewBlocked(false, false), null);
  assert.equal(reviewBlocked(false, true), "Working…");
  assert.match(reviewBlocked(true, false) ?? "", /^The session is working/);
  assert.equal(reviewBlocked(true, true), reviewBlocked(true, false));
});

const source = (path: string) => readFileSync(new URL(`../src/panels/${path}`, import.meta.url), "utf8");

test("a file's row keeps its Accept and Reject beside the control that folds it, not inside it", () => {
  const files = source("review/ReviewFiles.tsx");
  // A <summary> is a control: buttons inside it are axe's nested-interactive (J9's old known violation).
  assert.doesNotMatch(files, /<summary\b|<details\b/);
  const fold = files.slice(files.indexOf('className="review-fold"'));
  const tools = fold.indexOf("<HunkTools");
  assert.ok(tools > fold.indexOf("</button>"), "the file's tools come after the fold button closes");
  assert.match(files, /aria-expanded=\{open\} aria-controls=\{bodyId\}/);
});

test("the review pane has no disabled control without its reason in words", () => {
  // No checkpoints: the words, not a disabled select.
  assert.doesNotMatch(source("ReviewPanel.tsx"), /disabled=\{checkpoints\.length === 0\}/);
  assert.match(source("ReviewPanel.tsx"), /\{blocked\}/);
  const commit = source("review/ReviewCommit.tsx");
  assert.equal(commit.match(/disabled=\{blocked !== null\} aria-describedby=\{blocked \? reasonId : undefined\}/g)?.length, 2);
  assert.match(commit, /id=\{reasonId\}/);
});

test("the reason lines keep their place, so a press does not move the rows or buttons around them", () => {
  // Drawn only while blocked, the line above the files moved every row down and back on each Accept
  // or Reject (`working` is set for the length of the call). It is always drawn and holds two
  // lines: the session's own reason wraps to two in a side column, and one line's height let the
  // rows jump by a line when a turn started and ended.
  const pane = source("ReviewPanel.tsx");
  assert.doesNotMatch(pane, /blocked && \(\s*<p/);
  assert.match(pane, /\{files\.length > 0 && \(\s*<p className="muted review-reason" role="status">\s*\{blocked\}/);
  assert.doesNotMatch(source("review/ReviewCommit.tsx"), /\{blocked && \(/);
  assert.doesNotMatch(source("PullRequestCard.tsx"), /\{\(busy \|\| !client\) && \(/);
  const css = (path: string) => readFileSync(new URL(`../src/styles/${path}`, import.meta.url), "utf8");
  assert.match(css("panels/review.css"), /\.review-reason \{\s*min-height: calc\(2em \* var\(--lh-ui\)\);/);
  assert.match(css("pull-request.css"), /\.pr-reason \{\s*min-height: calc\(1em \* var\(--lh-ui\)\);/);
});

test("a control that is working stays in the page, so keyboard focus keeps its place", () => {
  // Resources' Unload was swapped for the words "Unloading…": the pressed button left the page and
  // focus fell to the document. It stays (aria-disabled, presses ignored), and the words are the
  // row's state, not text beside the button: text there widened the column and moved the button.
  const resources = source("ResourcesPanel.tsx");
  assert.doesNotMatch(resources, /unloading === model\.model \? \(\s*<span className="muted"/);
  assert.match(resources, /aria-disabled=\{unloading === model\.model\}/);
  assert.match(resources, /onClick=\{\(\) => unloading !== model\.model && unload\(model\.model\)\}/);
  assert.match(resources, /unloading === model\.model \? \(\s*<span role="status">\s*<Badge tone="accent">Unloading…<\/Badge>/);
  assert.doesNotMatch(resources, /unload-action/);
  // Worktrees' Refresh: the same, and its words are text beside it, not a tooltip on a disabled button.
  const worktrees = source("WorktreesPanel.tsx");
  assert.doesNotMatch(worktrees, /tooltip=\{loading \?/);
  assert.match(worktrees, /label="Refresh" aria-disabled=\{loading\} onClick=\{\(\) => !loading && load\(\)\}/);
  assert.match(worktrees, /loading && \(\s*<span className="muted" role="status">\s*Refreshing…/);
});

test("a file's Accept and Reject are drawn at rest, by a rule that outweighs the one that hides row tools", () => {
  // `.review-file-head button.row-tool { opacity: 1 }` weighed the same as the primitive's
  // `button.icon-only.row-tool { opacity: 0 }`, which loads later and won: the two were invisible.
  const css = (path: string) => readFileSync(new URL(`../src/styles/${path}`, import.meta.url), "utf8");
  const icons = css("primitives/icons.css");
  const hides = icons.indexOf("button.icon-only.row-tool {");
  const shows = icons.indexOf("button.icon-only.row-tool.row-tool-shown {");
  assert.ok(hides >= 0 && shows > hides, "the modifier comes after the rule it overrides");
  assert.match(icons.slice(shows), /^button\.icon-only\.row-tool\.row-tool-shown \{\s*opacity: 1;/);
  const files = source("review/ReviewFiles.tsx");
  assert.match(files, /<HunkTools shown disabled=\{disabled\} what="this file"/);
  assert.match(files, /<HunkTools disabled=\{disabled\} what="this change"/);
});

test("Show diff scrolls a file's first changed line into view whole, with room under it, and its name above when both fit", () => {
  const view = { top: 100, bottom: 256 };
  const after = (edges: { top: number; bottom: number }, by: number) => ({ top: edges.top - by, bottom: edges.bottom - by });
  // The row is below the panel's lower edge: the name goes to the top, the line shows under it.
  let name = { top: 300, bottom: 330 };
  let line = { top: 356, bottom: 374 };
  let by = revealOffset(view, name, line);
  assert.equal(after(name, by).top, view.top + LINE_MARGIN);
  assert.ok(after(line, by).bottom + LINE_MARGIN <= view.bottom);
  // The row is above the panel: the same place.
  name = { top: -200, bottom: -170 };
  line = { top: -144, bottom: -126 };
  by = revealOffset(view, name, line);
  assert.equal(after(name, by).top, view.top + LINE_MARGIN);
  // A panel too low for both: the line comes first, whole, and never flush with the edge or cut by a part of a pixel.
  name = { top: 300.4, bottom: 330.4 };
  line = { top: 520.4, bottom: 538.4 };
  by = revealOffset(view, name, line);
  assert.equal(after(line, by).bottom, view.bottom - LINE_MARGIN);
  assert.ok(after(line, by).top >= view.top);
});

test("Show diff moves nothing when the name and the changed line already show", () => {
  const view = { top: 100, bottom: 256 };
  assert.equal(revealOffset(view, { top: 120, bottom: 150 }, { top: 176, bottom: 194 }), 0);
  assert.equal(revealOffset(view, { top: 100, bottom: 130 }, { top: 238, bottom: 256 }), 0);
  // A line cut by a part of a pixel does not show whole: it is scrolled to.
  assert.ok(revealOffset(view, { top: 120, bottom: 150 }, { top: 238, bottom: 256.4 }) > 0);
  // The line shows but the name is above the edge: the name comes down.
  assert.ok(revealOffset(view, { top: 60, bottom: 90 }, { top: 176, bottom: 194 }) < 0);
});

test("Show diff minimally reveals the pane above or below a scrolling rail when it fits", () => {
  const rail = { top: 100, bottom: 500 };
  const upper = { top: -180, bottom: 12 };
  assert.equal(reviewRailOffset(rail, upper, { top: -95, bottom: -65 }, { top: -50, bottom: -32 }), -280);
  const lower = { top: 540, bottom: 732 };
  assert.equal(reviewRailOffset(rail, lower, { top: 590, bottom: 620 }, { top: 633, bottom: 651 }), 232);
  assert.equal(reviewRailOffset(rail, { top: 60, bottom: 252 }, { top: 113, bottom: 143 }, { top: 150, bottom: 168 }), 0);
});

test("Show diff moves a tall pane only enough to reveal the destination pair with margin", () => {
  const rail = { top: 100, bottom: 250 };
  const pane = { top: -50, bottom: 400 };
  assert.equal(reviewRailOffset(rail, pane, { top: 200, bottom: 220 }, { top: 235, bottom: 255 }), 13);
  assert.equal(reviewRailOffset(rail, pane, { top: 96, bottom: 116 }, { top: 142, bottom: 162 }), -12);
  assert.equal(reviewRailOffset(rail, pane, { top: 200, bottom: 220 }, { top: 230, bottom: 249 }), 0);
  assert.equal(reviewRailOffset({ top: 100, bottom: 140 }, pane, { top: 99, bottom: 117 }, { top: 120, bottom: 139 }), -1);
});

test("Show diff prioritizes the changed line when its filename cannot also fit", () => {
  const rail = { top: 100, bottom: 250 };
  const pane = { top: -50, bottom: 490 };
  const filename = { top: 270, bottom: 300 };
  const line = { top: 412, bottom: 430 };
  assert.equal(line.bottom - reviewRailOffset(rail, pane, filename, line), rail.bottom - LINE_MARGIN);
});

test("Show diff includes the actual divider bounds when a move can expose both pane and divider", () => {
  const rail = { top: 100, bottom: 500 };
  const pane = { top: 540, bottom: 732 };
  const name = { top: 590, bottom: 620 };
  const line = { top: 633, bottom: 651 };
  const below = { top: 728, bottom: 736 };
  assert.equal(below.bottom - reviewRailOffset(rail, pane, name, line, below), rail.bottom);
  const above = { top: -184, bottom: -176 };
  const shownAbove = reviewRailOffset(rail, { top: -180, bottom: 12 }, { top: -95, bottom: -65 }, { top: -50, bottom: -32 }, above);
  assert.equal(above.top - shownAbove, rail.top);
  assert.equal(reviewRailOffset(rail, { top: 120, bottom: 520 }, { top: 504, bottom: 515 }, { top: 515, bottom: 520 }, { top: 516, bottom: 524 }), 20);
  assert.equal(reviewRailOffset(rail, { top: 320, bottom: 512 }, { top: 370, bottom: 390 }, { top: 404, bottom: 421 }, { top: 508, bottom: 516 }), 0);
});

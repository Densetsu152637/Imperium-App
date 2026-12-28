// The four levels of a transcript (src/sessions/transcriptView.ts). Run with
// `pnpm -F @imperium/client test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Entry, ToolEntry } from "../src/sessions/sessions.ts";
import {
  describeWork,
  nextTranscriptView,
  summarizeWork,
  transcriptItemForEntry,
  transcriptItems,
  type TranscriptItem,
  type TranscriptView,
} from "../src/sessions/transcriptView.ts";

const tool = (callId: string, over: Partial<ToolEntry> = {}): ToolEntry => ({
  kind: "tool",
  callId,
  tool: "run_command",
  summary: callId,
  arguments: "",
  ok: true,
  output: "",
  durationMs: 1000,
  ...over,
});
const thought = (): Entry => ({ kind: "thinking", text: "hm", durationMs: 500, ended: true, startedAt: null, lastAt: null });
const user: Entry = { kind: "user", text: "Fix it" };
const say = (text: string): Entry => ({ kind: "assistant", text });
const approval: Entry = { kind: "permission", agentId: "root", requestId: 1, tool: "run_command", summary: "rm", answered: false };
const end: Entry = { kind: "turn", usage: { prompt_tokens: 1, completion_tokens: 1, cached_tokens: 0 } as never, costUsd: null, steps: 3 };

/** Twelve commands with a thought before each; the third failed. */
const twelve = Array.from({ length: 12 }, (_, i) => [thought(), tool(`c${i}`, i === 2 ? { ok: false } : {})]).flat();

const turn: Entry[] = [
  user, // 0
  say("Looking"), // 1
  ...twelve, // 2..25
  approval, // 26
  { kind: "task", taskId: "t", title: "Sub", brief: "b", model: "m" }, // 27
  tool("p", { tool: "run_script" }), // 28
  tool("inner", { parentCallId: "p", ok: false }), // 29
  say("Done"), // 30
  end, // 31
];

const shape = (items: TranscriptItem<Entry>[]): string[] =>
  items.map((item) =>
    item.kind === "entry" ? item.entry.kind : item.kind === "tools" ? `tools:${item.calls.length}` : item.kind === "program" ? `program:${item.calls.length}` : "work",
  );

const apart = Array.from({ length: 12 }, () => ["thinking", "tool"]).flat();
const full = ["user", "assistant", ...apart, "permission", "task", "program:1", "assistant", "turn"];
const expected: Record<TranscriptView, string[]> = {
  summary: ["user", "work", "permission", "assistant"],
  normal: ["user", "assistant", "tools:12", "permission", "task", "program:1", "assistant", "turn"],
  thinking: full,
  verbose: full,
};

for (const [view, items] of Object.entries(expected)) {
  test(`a turn of commands, an approval, a subagent and a program at ${view}`, () => {
    assert.deepEqual(shape(transcriptItems(turn, view as TranscriptView)), items);
  });
}

test("verbose never folds calls that stand together; normal folds them, also while they run", () => {
  const calls = [tool("a"), tool("b", { ok: null, durationMs: null })];
  assert.deepEqual(shape(transcriptItems(calls, "verbose")), ["tool", "tool"]);
  assert.deepEqual(shape(transcriptItems(calls, "thinking")), ["tools:2"]);
  assert.deepEqual(shape(transcriptItems(calls, "normal")), ["tools:2"]);
});

test("the work line holds the text in between, the calls and the thoughts, and counts them", () => {
  const item = transcriptItems(turn, "summary")[1]!;
  assert.ok(item.kind === "work");
  assert.equal(item.items.filter((inner) => inner.kind === "entry" && inner.entry.kind === "assistant").length, 1);
  assert.equal(item.work.calls, 14);
  assert.equal(item.work.failed, 2);
  // Twelve thoughts, twelve commands, and the program without the call it made.
  assert.equal(item.work.durationMs, 12 * 500 + 12 * 1000 + 1000);
  assert.equal(item.work.running, false);
});

test("while a turn runs the line shows the newest text in one line, and no text is taken for the reply", () => {
  const live = [user, tool("a"), say("First.\nNow testing"), tool("b", { ok: null, durationMs: null })];
  const items = transcriptItems(live, "summary");
  assert.deepEqual(shape(items), ["user", "work"]);
  assert.ok(items[1]!.kind === "work" && items[1].work.running && items[1].work.newest === "Now testing");
  // A reply that needed no call streams as itself.
  assert.deepEqual(shape(transcriptItems([user, say("Hel")], "summary")), ["user", "assistant"]);
  // A subagent that has finished has no turn entry: the caller says so.
  assert.deepEqual(shape(transcriptItems(live, "summary", { running: false })), ["user", "work", "assistant"]);
});

test("each turn has its own line, and a user's message, an error and a notice always show", () => {
  const entries: Entry[] = [user, tool("a"), say("one"), end, user, tool("b"), { kind: "error", message: "x" }, { kind: "notice", message: "Resumed" }];
  assert.deepEqual(shape(transcriptItems(entries, "summary")), ["user", "work", "assistant", "user", "work", "error", "notice"]);
});

const edit = (path: string, old_string: string, new_string: string, over: Partial<ToolEntry> = {}, extra: object = {}) =>
  tool(path + old_string, { tool: "edit_file", arguments: JSON.stringify({ path, old_string, new_string, ...extra }), output: `edited ${path}`, ...over });
const write = (path: string, over: Partial<ToolEntry> = {}) =>
  tool(path, { tool: "write_file", arguments: JSON.stringify({ path, content: "a\nb" }), output: `wrote 3 bytes to ${path} (2 lines changed)`, ...over });

const sizes: [string, ToolEntry[], [number | null, number | null, number | null]][] = [
  ["no file call", [tool("a")], [null, null, null]],
  ["edits, common lines not counted", [edit("a", "x\ny\nz", "x\nq\nr\nz"), edit("a", "m", "")], [1, 2, 2]],
  ["a replace-all edit", [edit("a", "x", "y", { output: "edited a (3 replacements)\n" }, { replace_all: true })], [1, 3, 3]],
  ["a failed edit changes nothing", [edit("a", "x", "y", { ok: false })], [null, null, null]],
  ["an overwrite has no known line numbers", [write("a")], [1, null, null]],
  ["a mixed turn leaves the numbers out", [edit("a", "x", "y"), write("b")], [2, null, null]],
  ["arguments cut at 8,000 characters keep the path", [edit("a", "x", "y", { arguments: `{"path":"a","old_string":"${"x".repeat(7_970)}` })], [1, null, null]],
  ["arguments cut before the path", [edit("a", "x", "y", { arguments: `{"content":"${"x".repeat(7_980)}` })], [null, null, null]],
];

for (const [name, calls, [files, added, removed]] of sizes) {
  test(`files and lines: ${name}`, () => {
    const work = summarizeWork(calls, false);
    assert.deepEqual([work.files, work.added, work.removed], [files, added, removed]);
  });
}

test("the line's words leave out what is unknown", () => {
  assert.equal(describeWork(summarizeWork([edit("a", "x", "y\nz")], false)), "Worked for 1.0 s, 1 call, 1 file changed (+2 −1)");
  assert.equal(describeWork(summarizeWork([write("a", { durationMs: null })], false)), "Worked, 1 call, 1 file changed");
});

test("a search hit lands on the line that holds it, at every level", () => {
  const at = (view: TranscriptView, index: number) => {
    const items = transcriptItems(turn, view);
    const found = transcriptItemForEntry(items, index, turn.length);
    return found === null ? null : shape(items)[found];
  };
  assert.equal(at("normal", 5), "tools:12");
  assert.equal(at("normal", 6), "tools:12"); // a thought, hidden at this level
  assert.equal(at("normal", 29), "program:1");
  assert.equal(at("summary", 1), "work");
  assert.equal(at("summary", 29), "work");
  assert.equal(at("summary", 30), "assistant");
  assert.equal(at("verbose", 5), "tool");
  assert.equal(at("normal", turn.length), null);
});

test("the shortcut steps through the four levels and round", () => {
  assert.equal(nextTranscriptView("summary"), "normal");
  assert.equal(nextTranscriptView("verbose"), "summary");
});

// The shared components render the markup the desktop's copies rendered before they moved
// (snapshots.json, recorded from those copies), and the markdown component never emits raw HTML.
// Run with `pnpm -F @imperium/ui test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { groupToolRuns, transcriptItems } from "@imperium/client";

import * as ui from "../src/index.ts";
import { cases } from "./fixtures.tsx";

const snapshots: Record<string, string> = JSON.parse(readFileSync(new URL("./snapshots.json", import.meta.url), "utf8"));

// The wait line and thinking block time themselves from the clock; the snapshots were recorded at this one.
const realNow = Date.now;
Date.now = () => 1_000_000;

const rendered = cases(ui as never, { stopShortcut: "Ctrl+." });

test("every fixture has a snapshot and every snapshot a fixture", () => {
  assert.deepEqual(Object.keys(rendered).sort(), Object.keys(snapshots).sort());
});

for (const [name, element] of Object.entries(rendered)) {
  test(`${name} renders the markup it had before the move`, () => {
    assert.equal(renderToStaticMarkup(element), snapshots[name]);
  });
}

const render = (type: unknown, props: Record<string, unknown>) => renderToStaticMarkup(createElement(type as never, props as never));
const noop = () => {};

test("the wait line's model is a tooltip the keyboard reaches, not a native title", () => {
  const html = render(ui.WaitLine, { view: { text: "Waiting", since: 0, model: "llamacpp:Qwen3-4B", action: "stop" }, stopShortcut: "Ctrl+.", onStop: noop });
  assert.ok(!html.includes("title="));
  assert.match(html, /<span class="wait-text" tabindex="0">Waiting<\/span>/);
  // Without a model there is nothing to explain, so the text is not a tab stop.
  assert.match(render(ui.WaitLine, { view: { text: "Waiting", since: 0, model: null, action: null }, stopShortcut: "Ctrl+." }), /<span class="wait-text">Waiting<\/span>/);
});

test("a badge's title is in the page as hidden text and a tooltip, never a native title", () => {
  const html = render(ui.Badge, { title: "More about it", children: "x" });
  assert.ok(!html.includes("title="));
  assert.match(html, /class="badge tone-neutral" tabindex="0">x<span class="visually-hidden"> \(More about it\)<\/span>/);
  assert.ok(!render(ui.Badge, { children: "x" }).includes("tabindex"));
  // A title that repeats the badge's words ("Idle" on "Idle") is dropped: no "Idle (Idle)".
  const same = render(ui.Badge, { title: "Idle", children: [createElement("span", { key: "m", "aria-hidden": "true" }, "○"), " Idle "] });
  assert.ok(!same.includes("visually-hidden") && !same.includes("tabindex") && !same.includes("tooltip-anchor"));
  // Inside a button it is no second tab stop; its text joins the button's name.
  const inside = render(ui.Badge, { title: "More about it", focusable: false, children: "x" });
  assert.ok(!inside.includes("tabindex"));
  assert.ok(inside.includes("More about it"));
});

test("the segmented control is a radio group with one tab stop", () => {
  const options = [{ value: "a", label: "A" }, { value: "b", label: "B", disabled: true }, { value: "c", label: "C" }];
  const html = render(ui.SegmentedControl, { label: "Theme", value: "c", options, onChange: noop });
  assert.match(html, /role="radiogroup" aria-label="Theme"/);
  assert.equal(html.match(/role="radio"/g)?.length, 3);
  assert.equal(html.match(/aria-checked="true"/g)?.length, 1);
  assert.equal(html.match(/tabindex="0"/g)?.length, 1);
  // Arrows wrap and skip the disabled choice; other keys do nothing.
  assert.equal(ui.segmentKey("ArrowRight", 0, options), 2);
  assert.equal(ui.segmentKey("ArrowDown", 2, options), 0);
  assert.equal(ui.segmentKey("ArrowLeft", 0, options), 2);
  assert.equal(ui.segmentKey("ArrowUp", 2, options), 0);
  assert.equal(ui.segmentKey("Enter", 0, options), null);
  // With nothing checked the first enabled choice takes Tab.
  assert.equal(ui.tabStop([{ value: "a", disabled: true }, { value: "b" }], "z"), 1);
});

test("the meter states its value, bounds and reading in words", () => {
  const html = render(ui.Meter, { label: "Memory", value: 15, max: 16, valueText: "15 of 16 GB", high: 12, danger: 15 });
  assert.match(html, /role="meter" aria-label="Memory" aria-valuenow="15" aria-valuemin="0" aria-valuemax="16" aria-valuetext="15 of 16 GB"/);
  assert.match(html, /class="ui-meter tone-danger"/);
  assert.equal(ui.meterTone(5, { high: 12, danger: 15 }), "neutral");
  assert.equal(ui.meterTone(12, { high: 12, danger: 15 }), "warn");
  assert.equal(ui.meterFraction(20, 0, 16), 1);
  assert.equal(ui.meterFraction(-1, 0, 16), 0);
  assert.equal(ui.meterFraction(3, 5, 5), 0);
});

test("the confirm dialog is an alert dialog described by its message, Cancel first and verbs on both buttons", () => {
  const html = render(ui.ConfirmDialog, { title: "Rotate the API token?", body: "Tools stop working.", confirmLabel: "Rotate token", tone: "danger", onConfirm: noop, onCancel: noop });
  assert.match(html, /role="alertdialog" aria-modal="true" aria-label="Rotate the API token\?" aria-describedby="([^"]+)"/);
  const described = /aria-describedby="([^"]+)"/.exec(html)?.[1];
  assert.match(html, new RegExp(`id="${described}" class="confirm-dialog-body">Tools stop working.`));
  assert.match(html, /<button type="button" class="ghost" autofocus="">Cancel<\/button><button type="button" class="danger">Rotate token<\/button>/);
});

test("the info tip is a disclosure button, closed until pressed", () => {
  const html = render(ui.InfoTip, { label: "About capped", children: "Capped sessions ask first." });
  assert.match(html, /aria-label="About capped" aria-expanded="false"/);
  assert.ok(!html.includes("Capped sessions ask first."));
});

test("a failure toast is an alert; the rest are announced by the list's live region; each has a dismiss button", () => {
  const html = render(ui.ToastHost, {
    toasts: [
      { id: "a", tone: "danger", title: "Could not send" },
      { id: "b", tone: "ok", title: "Saved" },
    ],
    onDismiss: noop,
  });
  assert.match(html, /<section class="toast-host" aria-label="Notifications">/);
  assert.match(html, /<div class="toast-list" aria-live="polite" aria-relevant="additions text">/);
  assert.equal(html.match(/role="alert"/g)?.length, 1);
  assert.equal(html.match(/role="status"/g), null);
  assert.equal(html.match(/aria-label="Dismiss"/g)?.length, 2);
});

test("the approval card offers Allow and Deny, the always choices one step away, and names an answer", () => {
  const always = [{ label: "Always this command, this session", description: "Runs it again without asking.", onSelect: noop }];
  const open = render(ui.ApprovalCard, { summary: "Run a command", command: "ls", always, onAllow: noop, onDeny: noop });
  assert.match(open, /role="group" aria-label="Approval request"/);
  assert.match(open, /<pre class="approval-card-command" tabindex="0"><code>ls<\/code><\/pre>/);
  assert.match(open, /> Allow<\/button>/);
  assert.match(open, /> Deny<\/button>/);
  assert.match(open, /aria-expanded="false"[^>]*>Always…/);
  assert.ok(!open.includes("Runs it again"), "the always choices wait behind Always…");
  for (const [decision, words] of Object.entries(ui.DECISION_TEXT)) {
    const answered = render(ui.ApprovalCard, { summary: "Run a command", answered: decision });
    assert.ok(answered.includes(words));
    assert.ok(!answered.includes("> Allow</button>"));
  }
  // A comment on the denial is offered only where it is taken.
  assert.ok(!open.includes("Deny with a comment"));
  const commented = render(ui.ApprovalCard, { summary: "Run a command", onAllow: noop, onDeny: noop, onDenyWithComment: noop });
  assert.match(commented, /aria-expanded="false"[^>]*>.*Deny with a comment…<\/button>/);
  // One that is over with no decision to name says how in the view's own words.
  const closed = render(ui.ApprovalCard, { summary: "Run a command", answered: "closed", decisionText: "Withdrawn: the turn was stopped" });
  assert.match(closed, /<p class="approval-card-decision closed">Withdrawn: the turn was stopped<\/p>/);
  // An ApprovalInfo in a list keeps the list's semantics: the item holds the group.
  assert.match(render(ui.ApprovalCard, { approval: { id: 1, kind: "push", summary: "Push" }, onRespond: noop }), /^<li class="approval-card-item"><div role="group"/);
});

test("the copy table names the core and the decision once", () => {
  assert.equal(ui.COPY.core, "Imperium Core");
  assert.deepEqual([ui.COPY.allow, ui.COPY.deny], ["Allow", "Deny"]);
});

const markdown = (text: string, skipHtml = false) => renderToStaticMarkup(createElement(ui.Markdown, { skipHtml, children: text }));

test("markdown renders its syntax", () => {
  assert.equal(markdown("**bold** and ~~gone~~"), "<p><strong>bold</strong> and <del>gone</del></p>");
  assert.match(markdown("| a |\n| - |\n| 1 |"), /<table>/);
});

test("markdown shows a <script> as escaped text", () => {
  const html = markdown("<script>alert(1)</script>");
  assert.ok(!html.includes("<script"));
  assert.equal(html, "&lt;script&gt;alert(1)&lt;/script&gt;");
});

test("markdown shows an <img onerror> as escaped text", () => {
  const html = markdown('before <img src=x onerror="alert(1)"> after');
  assert.ok(!html.includes("<img"));
  assert.match(html, /&lt;img src=x onerror=&quot;alert\(1\)&quot;&gt;/);
});

test("markdown keeps javascript: out of links and drops HTML when asked", () => {
  assert.ok(!/href="javascript:/i.test(markdown("[x](javascript:alert(1))")));
  assert.ok(!markdown("a <b>b</b>", true).includes("&lt;b&gt;"));
});

test("the group and work lines are buttons that say their count and whether they are open", () => {
  const call = (callId: string, ok: boolean) => ({ kind: "tool", callId, tool: "run_command", summary: "git status", arguments: "", ok, output: "", durationMs: 1000 });
  const html = render(ui.ToolGroup, { calls: [call("a", true), call("b", false)] });
  assert.match(html, /<button type="button" class="tool-line" aria-expanded="false">/);
  assert.match(html, /Ran 2 commands<\/span><span class="tool-failure">1 failed<\/span><\/button>/);
  const work = { running: false, durationMs: 2000, calls: 2, failed: 1, files: null, added: null, removed: null, newest: null };
  const line = render(ui.WorkLine, { work, children: () => null });
  assert.match(line, /<button type="button" class="tool-line" aria-expanded="false">/);
  assert.match(line, /Worked for 2\.0 s, 2 calls<\/span><span class="tool-failure">1 failed<\/span><\/button>/);
});

test("a transcript of 5,000 entries renders at Normal within 10 % of the time it took before the levels", (t) => {
  const entries = Array.from({ length: 5000 }, (_, i) => {
    switch (i % 5) {
      case 0:
        return { kind: "user", text: `Question ${i}` };
      case 1:
        return { kind: "thinking", text: "Considering.", durationMs: 1000, ended: true, startedAt: 0, lastAt: 1000 };
      case 4:
        return { kind: "assistant", text: `Answer ${i}` };
      default:
        return { kind: "tool", callId: `c${i}`, tool: "run_command", summary: `step ${i}`, arguments: "{}", ok: true, output: "ok", durationMs: 10 };
    }
  }) as never[];
  type Item = { kind: string; index: number; calls?: unknown[]; entry?: { kind: string; text?: string } };
  const row = (item: Item) => {
    if (item.kind === "tools") return createElement(ui.ToolGroup as never, { key: item.index, calls: item.calls } as never);
    if (item.entry!.kind === "thinking") return createElement(ui.ThinkingBlock as never, { key: item.index, entry: item.entry } as never);
    return createElement("div", { key: item.index }, item.entry!.text);
  };
  const timed = (items: () => unknown[]) => {
    const start = performance.now();
    renderToStaticMarkup(createElement("div", null, (items() as Item[]).map(row)));
    return performance.now() - start;
  };
  // What the transcript did before the levels: `groupToolRuns` over every entry. The two are
  // measured in turn, so a busy machine slows both alike.
  const before: number[] = [];
  const now: number[] = [];
  for (let run = 0; run < 7; run++) {
    before.push(timed(() => groupToolRuns(entries)));
    now.push(timed(() => transcriptItems(entries, "normal")));
  }
  const median = (times: number[]) => [...times].sort((a, b) => a - b)[3]!;
  t.diagnostic(`5,000 entries: before ${median(before).toFixed(1)} ms, normal ${median(now).toFixed(1)} ms`);
  assert.ok(median(now) <= median(before) * 1.1, `${median(now)} ms against ${median(before)} ms`);
});

test.after(() => {
  Date.now = realNow;
});

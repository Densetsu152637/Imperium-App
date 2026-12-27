// A persistent agent's page and row: status, the calls of its buttons, the activity links and the
// session menu. Rendered to markup or called as functions, without a window.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { AgentPageView } = await import("../src/panels/agents/AgentPage.tsx");
const { AgentStatusDisplay } = await import("../src/panels/agents/AgentStatusDisplay.tsx");
const { AgentRow } = await import("../src/panels/agents/AgentList.tsx");
const { menuItems, AGENT_ARCHIVE_REASON, AGENT_RENAME_REASON } = await import("../src/panels/SessionRow.tsx");
const calls = await import("../src/sessions/agentPage.ts");

const agent = { id: "a1", name: "Planner", role: "", session_id: "s1", initiative: "off", permissions: { mcp: "all", mcp_servers: [], plugins: "all", plugin_names: [], local_files_only: false } } as never;

const view = (over: Record<string, unknown> = {}) =>
  renderToStaticMarkup(
    createElement(AgentPageView, {
      agent,
      status: { state: "idle" },
      busy: false,
      error: null,
      stopped: null,
      activity: [],
      fresh: null,
      onBack: () => {},
      onEdit: () => {},
      onOpenSession: () => {},
      onPause: () => {},
      onResume: () => {},
      onRestart: () => {},
      onFresh: () => {},
      onStartFresh: () => {},
      ...over,
    } as never),
  );

/** Every button element under `node`, without rendering child components. */
const buttons = (node: ReactNode): { props: { onClick?: () => void; children?: ReactNode } }[] => {
  if (Array.isArray(node)) return node.flatMap(buttons);
  if (!isValidElement<{ onClick?: () => void; children?: ReactNode }>(node)) return [];
  return [...(node.type === "button" ? [node] : []), ...buttons(node.props.children)];
};

test("the name opens the agent's page and Open chat its session", () => {
  const opened: string[] = [];
  const row = AgentRow({
    agent,
    models: {} as never,
    suggestions: 0,
    deleting: false,
    busy: false,
    onDeleting: () => {},
    onRemove: () => {},
    onEdit: () => {},
    status: undefined,
    onShow: (id) => opened.push(`page ${id}`),
    onOpenSession: (id) => opened.push(`chat ${id}`),
  });
  for (const button of buttons(row).slice(0, 2)) button.props.onClick?.();
  assert.deepEqual(opened, ["page a1", "chat s1"]);
});

test("a row whose agent did not start says so and why, also with a session", () => {
  const row = (over: Record<string, unknown>) =>
    renderToStaticMarkup(
      createElement(AgentRow, {
        agent: { ...(agent as object), ...over },
          models: { models: [], local: [], defaultModel: null, sessionModels: {} },
        suggestions: 0,
        deleting: false,
        busy: false,
        onDeleting: () => {},
        onRemove: () => {},
        onEdit: () => {},
        status: { state: "idle" },
        onShow: () => {},
        onOpenSession: () => {},
      } as never),
    );
  const failed = row({ start_error: "the model is unavailable" });
  assert.match(failed, /Not running/);
  assert.match(failed, /the model is unavailable/);
  assert.match(row({ session_id: null }), /disabled=""[^>]*>Open chat/);
});

test("the buttons call their methods", async () => {
  const made: [string, unknown][] = [];
  const caller = {
    call: async <T>(method: string, params?: unknown) => {
      made.push([method, params]);
      return { stopped: ["a turn"] } as T;
    },
  };
  const ref = { environment_id: "e", agent_id: "a1" };
  assert.deepEqual(await calls.pauseAgent(caller, ref), ["a turn"]);
  await calls.resumeAgent(caller, ref);
  await calls.restartAgent(caller, ref);
  await calls.freshConversation(caller, ref, false);
  assert.deepEqual(
    made.map(([method]) => method),
    ["pause", "resume", "restart", "fresh_conversation"].map((name) => `environments.agent_${name}`),
  );
  assert.deepEqual(made[3]?.[1], { ...ref, clear_notes: false });
});

test("the status updates from the event of its own environment", () => {
  const event = { method: "environments.agent_status", params: { environment_id: "e", agent_id: "a1", status: { state: "paused" } } };
  assert.deepEqual(calls.statusOfNotification(event as never, "e"), { agentId: "a1", status: { state: "paused" } });
  assert.equal(calls.statusOfNotification(event as never, "other"), null);
});

test("Pause is present, a paused agent offers Resume, and there is no on/off switch", () => {
  assert.match(view(), />Pause</);
  assert.doesNotMatch(view(), /role="switch"/);
  const paused = view({ status: { state: "paused" } });
  assert.match(paused, />Resume</);
  assert.doesNotMatch(paused, />Pause</);
});

test("the page lists what Pause stopped", () => {
  assert.match(view({ stopped: ["a running turn"] }), /Stopped by Pause.*a running turn/s);
});

test("Fresh conversation says notes are kept and offers to clear them", () => {
  const markup = view({ fresh: { clearNotes: false } });
  assert.match(markup, /notes are kept/);
  assert.match(markup, /type="checkbox"/);
  assert.match(markup, /Also clear the notes/);
});

test("a started session in the activity links to it", () => {
  const entry = { at_ms: 1, kind: "session_started", text: "Started a session", session_id: "s2" };
  assert.deepEqual(calls.activityLink(entry as never), { sessionId: "s2", label: "Open session" });
  assert.match(view({ activity: [entry] }), /Open session/);
  assert.equal(calls.activityLink({ at_ms: 1, kind: "turn_ended", text: "" } as never), null);
});

test("the status display takes only the status; the page needs no cost or notice data", () => {
  const markup = renderToStaticMarkup(createElement(AgentStatusDisplay, { status: { state: "blocked", reason: "No model" } }));
  assert.match(markup, /Blocked.*No model/s);
  assert.match(view(), /Planner/);
});

test("an agent's session menu has Agent settings and says why Rename and Archive are off", () => {
  const session = { summary: { session_id: "s1", persistent: true } } as never;
  let settings = 0;
  const items = menuItems(session, { title: "t", place: "p", persistent: true }, {} as never, () => {}, () => settings++);
  const item = (label: string) => items.find((entry) => "label" in entry && entry.label === label) as { disabled?: boolean; reason?: string; onSelect: () => void };
  item("Agent settings").onSelect();
  assert.equal(settings, 1);
  assert.deepEqual([item("Rename").disabled, item("Rename").reason], [true, AGENT_RENAME_REASON]);
  assert.deepEqual([item("Archive").disabled, item("Archive").reason], [true, AGENT_ARCHIVE_REASON]);
});

const notes = await import("../src/sessions/agentNotes.ts");
const { AgentNotesView } = await import("../src/panels/agents/AgentNotesSection.tsx");
const { AgentContextList } = await import("../src/panels/agents/AgentContextList.tsx");

test("notes show the time and turn of their last change, and proposals can be decided", () => {
  const markup = renderToStaticMarkup(
    createElement(AgentNotesView, {
      notes: [{ id: "n1", text: "Use pnpm", written_at: 0, turn: "7" }],
      proposals: [{ id: "p1", text: "Prefer small commits", created_at: 0, source: "review" }],
      draft: null,
      clearing: false,
      busy: false,
      error: null,
    } as never),
  );
  for (const expected of ["Use pnpm", "by turn 7", "Edit note", "Clear notes", "Prefer small commits", "Accept", "Dismiss"]) {
    assert.ok(markup.includes(expected), expected);
  }
});

test("editing, clearing and deciding call their methods", async () => {
  const made: [string, unknown][] = [];
  const caller = {
    call: async <T>(method: string, params?: unknown) => {
      made.push([method, params]);
      return {} as T;
    },
  };
  const ref = { environment_id: "e", agent_id: "a1" };
  await notes.writeNote(caller, ref, "new", "n1");
  await notes.clearNotes(caller, ref);
  await notes.decideProposal(caller, ref, "p1", false);
  assert.deepEqual(made, [
    ["environments.agent_note_write", { ...ref, entry_id: "n1", text: "new" }],
    ["environments.agent_notes_clear", ref],
    ["environments.agent_note_decide", { ...ref, proposal_id: "p1", accept: false }],
  ]);
});

test("the context list shows categories with sizes and the loaded skills", () => {
  const call = (tool: string, args: unknown, ok = true) => ({ kind: "tool", tool, ok, arguments: JSON.stringify(args) });
  const session = {
    breakdowns: { root: { categories: [{ key: "system_base", label: "System prompt", tokens: 1200 }] } },
    entries: [call("load_skill", { name: "pdf" }), call("call_tool", { name: "load_skill", arguments: { name: "docs" } }), call("load_skill", { name: "no" }, false)],
  };
  const markup = renderToStaticMarkup(createElement(AgentContextList, { session: session as never }));
  assert.match(markup, /System prompt: /);
  assert.match(markup, /Loaded skills: pdf, docs/);
});

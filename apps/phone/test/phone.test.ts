import assert from "node:assert/strict";
import { test } from "node:test";

import type { SessionState } from "@imperium/client";
import type { AgentEvent, ApprovalInfo, Notification, SessionSummary } from "@imperium/protocol";

import type { ComputerView, LinkStatus } from "../src/bridge/native.ts";
import { followSession } from "../src/state/follow.ts";
import { INITIAL, reducePhone, runsOn, selectedComputer, waiting, type ComputerState, type PhoneAction, type PhoneState } from "../src/state/phone.ts";

const view = (id: string, status: LinkStatus = "connected"): ComputerView => ({ id, name: id, address: `wss://${id}/rpc`, status });
const approval = (id: number): ApprovalInfo => ({ id, kind: "push", summary: `request ${id}`, requested_at: "2026-12-22T00:00:00Z" });
const run = (actions: PhoneAction[], from: PhoneState = INITIAL): PhoneState => actions.reduce(reducePhone, from);
const notified = (method: string, params: unknown): PhoneAction => ({ type: "notified", computer: "a", method, params, at: 0 });
const ids = (state: PhoneState) => waiting(selectedComputer(state)!).map(({ id }) => id);

test("a status that overtakes the list is kept", () => {
  const state = run([
    { type: "status", view: view("b") },
    { type: "listed", views: [view("a", "connecting"), view("b", "connecting")] },
  ]);
  assert.deepEqual(
    state.computers!.map((computer) => [computer.view.id, computer.view.status]),
    [
      ["a", "connecting"],
      ["b", "connected"],
    ],
  );
});

test("a revoked computer stays in the list as not paired", () => {
  const state = run([
    { type: "listed", views: [view("a")] },
    { type: "status", view: view("a", "unpaired") },
  ]);
  assert.equal(selectedComputer(state)!.view.status, "unpaired");
});

test("requests announced while the list is on its way are kept, and answered ones go", () => {
  const before = run([{ type: "listed", views: [view("a")] }, notified("approval.requested", approval(1)), { type: "loading", computer: "a" }, notified("approval.requested", approval(3))]);
  const state = run([{ type: "loaded", computer: "a", approvals: [approval(2)], sessions: [] }], before);
  assert.deepEqual(ids(state), [2, 3], "1 was answered elsewhere before the list was made");
  assert.deepEqual(ids(run([{ type: "answered", computer: "a", approval: 2, found: true }], state)), [3]);
});

// A computer numbers its requests from 1 again after a restart.
const another: ApprovalInfo = { id: 1, kind: "push", summary: "another request 1", requested_at: "2026-12-22T01:00:00Z" };
const shown = (state: PhoneState) => selectedComputer(state)!.approvals.map(({ summary, closed }) => [summary, closed]);

test("nothing from an earlier connection can be answered on the next one", () => {
  const listed = run([
    { type: "listed", views: [view("a")] },
    { type: "loaded", computer: "a", approvals: [approval(1)], sessions: [] },
  ]);
  const withdrawn = run([notified("approval.withdrawn", { id: 1, reason: "the session ended" })], listed);
  const answered = run([{ type: "answered", computer: "a", approval: 1, found: false }], listed);
  const announced = run([notified("approval.requested", approval(2))], listed);
  for (const before of [listed, withdrawn, answered, announced]) {
    const lost = run([{ type: "status", view: view("a", "offline") }], before);
    assert.deepEqual(shown(lost), []);
    const back = run([{ type: "status", view: view("a") }, { type: "loading", computer: "a" }], lost);
    assert.deepEqual(shown(back), [], "none between the connection and its list");
    assert.deepEqual(shown(run([{ type: "loaded", computer: "a", approvals: [another], sessions: [] }], back)), [["another request 1", undefined]]);
  }
  assert.deepEqual(shown(run([{ type: "status", view: view("a") }], listed)), [], "also when the loss itself was not seen");
});

test("a listed request with a known number and another time replaces the known one", () => {
  const state = run([
    { type: "listed", views: [view("a")] },
    { type: "loaded", computer: "a", approvals: [approval(1)], sessions: [] },
    { type: "answered", computer: "a", approval: 1, found: false },
  ]);
  assert.deepEqual(shown(run([{ type: "loaded", computer: "a", approvals: [approval(1)], sessions: [] }], state)), [["request 1", "Already answered"]]);
  assert.deepEqual(shown(run([{ type: "loaded", computer: "a", approvals: [another], sessions: [] }], state)), [["another request 1", undefined]]);
});

test("a withdrawn or already answered request says so until dismissed", () => {
  const state = run([
    { type: "listed", views: [view("a")] },
    { type: "loaded", computer: "a", approvals: [approval(1), approval(2)], sessions: [] },
    notified("approval.withdrawn", { id: 1, reason: "the session ended" }),
    { type: "answered", computer: "a", approval: 2, found: false },
  ]);
  assert.deepEqual(ids(state), []);
  assert.deepEqual(
    selectedComputer(state)!.approvals.map(({ closed }) => closed),
    ["Withdrawn: the session ended", "Already answered"],
  );
  assert.equal(selectedComputer(run([{ type: "dismissed", computer: "a", approval: 1 }], state))!.approvals.length, 1);
});

test("schedules, fixes and pull requests show as activity, newest first", () => {
  const state = run([
    { type: "listed", views: [view("a")] },
    notified("schedule.event", { schedule_id: "s", status: "started", session_id: null, summary: "" }),
    notified("schedule.event", { schedule_id: "s", status: "failed", session_id: null, summary: "no model" }),
    notified("autofix.event", { repo: "o/r", pull_request: 7, status: "awaiting_approval" }),
    notified("something.new", {}),
  ]);
  assert.deepEqual(
    selectedComputer(state)!.activity.map(({ text }) => text),
    ["o/r#7: awaiting approval", "Schedule s failed: no model"],
  );
});

test("forgetting the shown computer shows another", () => {
  const state = run([{ type: "listed", views: [view("a"), view("b")] }, { type: "forgotten", computer: "a" }]);
  assert.equal(state.selected, "b");
  assert.equal(run([{ type: "forgotten", computer: "b" }], state).selected, null);
});

test("a followed session applies early events after its history, and stops when told to", async () => {
  const text = (value: string): AgentEvent => ({ agent_id: "root", event: { type: "text_delta", text: value } });
  let listener: (notification: Notification) => void = () => undefined;
  let answer: (value: unknown) => void = () => undefined;
  const client = {
    call: <Result>() =>
      new Promise<Result>((resolve) => {
        answer = resolve as (value: unknown) => void;
      }),
    onNotification: (next: (notification: Notification) => void) => {
      listener = next;
      return () => {
        listener = () => undefined;
      };
    },
  };
  const send = (session_id: string, value: string) => listener({ jsonrpc: "2.0", method: "session.event", params: { session_id, ...text(value) } });
  const seen: SessionState[] = [];
  const summary = { session_id: "s", status: "idle", status_detail: null, hold: null } as unknown as SessionSummary;
  const stop = followSession(client, summary, (session) => seen.push(session), (reason) => assert.fail(String(reason)));
  send("s", "b");
  send("other", "x");
  answer({ history: [text("a")] });
  await new Promise((resolve) => setImmediate(resolve));
  send("s", "c");
  stop();
  send("s", "d");
  const transcript = seen.at(-1)!.entries.map((entry) => (entry.kind === "assistant" ? entry.text : entry.kind));
  assert.deepEqual(transcript, ["abc"]);
});

test("a session handed to a server joins the paired computer that runs its lineage", () => {
  const session = (away: boolean) => ({ session_id: "s1", away: away ? { computer: "server", state: "active" } : null }) as unknown as SessionSummary;
  const computer = (id: string, sessions: SessionSummary[]) => ({ view: view(id), sessions }) as unknown as ComputerState;
  assert.equal(runsOn([computer("pc", [session(true)]), computer("server", [session(false)])], "pc", session(true))?.view.id, "server");
  // Nothing is guessed when no paired computer runs it, or it never left.
  assert.equal(runsOn([computer("pc", [session(true)])], "pc", session(true)), null);
  assert.equal(runsOn([computer("server", [session(false)])], "pc", session(false)), null);
});

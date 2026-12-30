// Ways out of the environment window and an agent's page while something is half written
// (src/environments/window/windowActions.ts and drafts.ts).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { openSession, windowActions } = await import("../src/environments/window/windowActions.ts");
const { discardThen } = await import("../src/environments/window/drafts.ts");
const { sessionsDraftOf } = await import("../src/environments/environmentSections.ts");

/** The window of a saved environment with nothing changed but `drafts`. */
function window(drafts: Record<string, boolean>) {
  const done: string[] = [];
  const w = {
    environment: { name: "e", pet: "", project_worktrees: true, worktree_dir: null },
    creating: false,
    name: "e",
    choice: { icon: "i", color: "c" },
    initialChoice: { icon: "i", color: "c" },
    pet: "",
    projectWorktrees: true,
    worktreeDir: "",
    sessions: sessionsDraftOf(undefined),
    runtime: { kind: "local" },
    runtimeChanged: false,
    newFolders: [],
    permissionsChanged: false,
    agentForm: { open: false, dirty: false },
    drafts,
    discarding: false,
    setDiscarding: () => done.push("asked"),
  };
  const props = { onClose: () => done.push("closed"), onOpenSession: (id: string) => done.push(`chat ${id}`) };
  return { w: w as never, props: props as never, done };
}

const answer = (discard: boolean) => async () => discard;
const settle = () => new Promise((done) => setTimeout(done, 0));

test("Escape with a half written note asks instead of closing", () => {
  const { w, props, done } = window({ note: true });
  windowActions(w, props).requestClose(true);
  assert.deepEqual(done, ["asked"]);
});

test("opening a chat with a draft asks first and keeps everything when refused", async () => {
  for (const [drafts, discard, expected] of [
    [{ schedule: true }, false, []],
    [{ schedule: true }, true, ["chat s", "closed"]],
    [{}, false, ["chat s", "closed"]],
  ] as const) {
    const { w, props, done } = window({ ...drafts });
    openSession(w, props, answer(discard), "s");
    await settle();
    assert.deepEqual(done, expected);
  }
});

test("leaving runs at once without a draft and only when discarded with one", async () => {
  let left = 0;
  discardThen(false, answer(false), () => left++);
  discardThen(true, answer(false), () => left++);
  await settle();
  assert.equal(left, 1);
  discardThen(true, answer(true), () => left++);
  await settle();
  assert.equal(left, 2);
});

test("the note, the schedule and the agent page are wired to the question", () => {
  const read = (file: string) => readFileSync(new URL(`../src/${file}`, import.meta.url), "utf8");
  assert.match(read("panels/agents/AgentNotesSection.tsx"), /useReportDraft\("note"/);
  assert.match(read("panels/agents/AgentSchedules.tsx"), /useReportDraft\("schedule"/);
  const page = read("panels/agents/AgentPage.tsx");
  assert.match(page, /onBack=\{\(\) => discardThen\(/);
  assert.match(page, /onEdit=\{\(\) => discardThen\(/);
  assert.match(read("environments/window/WindowSections.tsx"), /openSession\(w, props, confirm, sessionId\)/);
});

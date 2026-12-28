// Which sections the environment window shows, how it saves and closes, and that each section
// still renders its controls (the window itself needs a DOM, so controls are checked against the
// sources that render them).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { readSplit } from "./splitSource.ts";

import { agentDraftDirty, draftOfPermissions, suggestionsLabel } from "../src/sessions/agents.ts";
import {
  closeAction,
  environmentDirty,
  footerSaveBlocked,
  initialSection,
  paneHidden,
  saveTarget,
  sectionsFor,
  type EnvironmentSectionId,
  WORKTREE_LABELS,
  remoteWorktreeNotice,
  worktreeDirDraft,
  worktreeOverridePlaceholder,
  builtInMode,
  followLabel,
  sessionsChanged,
  sessionsDraftOf,
  sessionsRecord,
  workerMissing,
} from "../src/environments/environmentSections.ts";

const ids = (kind: { creating: boolean; builtin: boolean }) => sectionsFor(kind).map((section) => section.id);
const read = readSplit;

test("an existing environment shows every section, in order", () => {
  assert.deepEqual(ids({ creating: false, builtin: false }), [
    "general",
    "folders",
    "sessions",
    "agents",
    "memory",
    "config",
    "permissions",
    "danger",
  ]);
});

test("a new environment has no working folder, configuration file or delete", () => {
  assert.deepEqual(ids({ creating: true, builtin: false }), ["general", "folders", "sessions", "agents", "permissions"]);
});

test("Home cannot be deleted but keeps its other sections", () => {
  assert.deepEqual(ids({ creating: false, builtin: true }), [
    "general",
    "folders",
    "sessions",
    "agents",
    "memory",
    "config",
    "permissions",
  ]);
});

test("the window opens on General, or on the Danger zone to confirm a delete", () => {
  assert.equal(initialSection({ creating: false, builtin: false }, false), "general");
  assert.equal(initialSection({ creating: false, builtin: false }, true), "danger");
  assert.equal(initialSection({ creating: false, builtin: true }, true), "general");
  assert.equal(initialSection({ creating: true, builtin: false }, true), "general");
});

test("Ctrl+S saves the open agent form; the footer Save waits while it is dirty", () => {
  assert.equal(saveTarget(true, true), "agent");
  assert.equal(saveTarget(true, false), "environment", "an open but clean form leaves the shortcut to the environment");
  assert.equal(saveTarget(false, false), "environment");
  assert.equal(footerSaveBlocked(true), true);
  assert.equal(footerSaveBlocked(false), false);
});

test("an agent form is dirty once something differs from what it opened with", () => {
  const blank = draftOfPermissions(undefined);
  const form = (name: string, role: string, local = false) => ({
    name,
    role,
    access: { ...blank, localOnly: local },
    initial: blank,
  });
  assert.equal(agentDraftDirty(form("", ""), null), false);
  assert.equal(agentDraftDirty(form("Planner", ""), null), true);
  assert.equal(agentDraftDirty(form("", "", true), null), true);
  assert.equal(agentDraftDirty(form("Planner", "Plan"), { name: "Planner", role: "Plan" }), false);
  assert.equal(agentDraftDirty(form("Planner", "Other"), { name: "Planner", role: "Plan" }), true);
});

test("switching sections only hides the Agents pane, so its state is kept", () => {
  const all: EnvironmentSectionId[] = ["general", "folders", "sessions", "agents", "permissions"];
  assert.equal(paneHidden("agents", "agents"), false);
  for (const other of all.filter((id) => id !== "agents")) assert.equal(paneHidden(other, "agents"), true);
  // Each of them is a section a person can switch to, Sessions among them.
  for (const id of all) assert.ok(ids({ creating: true, builtin: false }).includes(id), id);
  const source = read("environments/EnvironmentWindow.tsx");
  assert.ok(/<div className="environment-section" hidden=\{paneHidden\(current\.id, "agents"\)\}>\s*<DraftContext\.Provider value=\{w\.reportDraft\}>\s*<EnvironmentAgents/.test(source));
  assert.ok(!source.includes('current.id === "agents"'));
});

test("closing with unsaved edits asks first, and asking again discards", () => {
  assert.equal(closeAction(false, false), "close");
  assert.equal(closeAction(true, false), "confirm");
  assert.equal(closeAction(true, true), "close");
  // Esc never discards: with nothing unsaved it closes, but while asking it only dismisses the question.
  assert.equal(closeAction(false, false, true), "close");
  assert.equal(closeAction(true, false, true), "confirm");
  assert.equal(closeAction(true, true, true), "dismiss");
  assert.equal(environmentDirty({ name: false, agent: false }), false);
  assert.equal(environmentDirty({ name: false, agent: true }), true);
});

test("suggestions waiting show as a badge", () => {
  assert.equal(suggestionsLabel(0), null);
  assert.equal(suggestionsLabel(1), "1 suggestion");
  assert.equal(suggestionsLabel(3), "3 suggestions");
});

/** The controls each section holds (accessible names or text) and the source that renders them. */
const SECTION_CONTROLS: Record<EnvironmentSectionId, { file: string; controls: (string | RegExp)[] }> = {
  general: {
    file: "environments/EnvironmentWindow.tsx",
    controls: ['label="Name"', "Search icons", 'aria-label="Icon"', "<ColourPicker ", /<ColourRow\s+label="Colour"/, 'label="Pet"'],
  },
  folders: {
    file: "environments/EnvironmentWindow.tsx",
    controls: ["Add folder", 'aria-label="Folder path"', "Add path", "Remove ${folder}", "<EnvironmentRuntimeFields"],
  },
  agents: {
    file: "panels/EnvironmentAgents.tsx",
    controls: [
      "Add agent",
      "Edit ${agent.name}",
      "Delete ${agent.name}",
      "<AgentInitiative",
      "Local files only",
      "MCP servers",
      "Plugins",
      "Save agent",
    ],
  },
  memory: { file: "environments/EnvironmentWindow.tsx", controls: ["Open Memory.md", "Open folder"] },
  config: { file: "panels/EnvironmentConfigSection.tsx", controls: ["Reload", "Applied", "Refused"] },
  permissions: { file: "environments/EnvironmentWindow.tsx", controls: ["<PermissionsEditor"] },
  danger: { file: "environments/EnvironmentWindow.tsx", controls: ["Delete environment", "Keep"] },
  sessions: { file: "environments/window/SessionsSection.tsx", controls: ['label="New sessions start in"', 'label="Ratio profile"'] },
};

test("every section lists controls, and each control is rendered by its source", () => {
  const all = sectionsFor({ creating: false, builtin: false }).map((section) => section.id);
  assert.deepEqual(Object.keys(SECTION_CONTROLS).sort(), [...all].sort());
  for (const id of all) {
    const { file, controls } = SECTION_CONTROLS[id];
    const source = read(file);
    for (const control of controls) {
      const found = typeof control === "string" ? source.includes(control) : control.test(source);
      assert.ok(found, `${id}: ${file} renders "${control}"`);
    }
  }
  // The Colour control is the shared colour row, which gives its radio group the label as its accessible name.
  assert.match(read("components/ColourRow.tsx"), /role="radiogroup" aria-label=\{label\}/);
});

test("the window is built on the shared modal and asks before discarding", () => {
  const source = read("environments/EnvironmentWindow.tsx");
  assert.ok(source.includes("<Dialog"));
  assert.ok(!source.includes("createPortal"));
  assert.ok(source.includes("Discard changes?"));
  assert.ok(source.includes("if (!event.repeat) a.requestClose(true)"));
});

test("the worktrees folder is trimmed, and a change is only what differs from the saved value", () => {
  assert.deepEqual(worktreeDirDraft(null, ""), { changed: false, value: "" });
  assert.deepEqual(worktreeDirDraft(undefined, "  /work/trees "), { changed: true, value: "/work/trees" });
  assert.deepEqual(worktreeDirDraft("/work/trees", "/work/trees"), { changed: false, value: "/work/trees" });
  // Clearing the saved folder is a change to the empty value, which the daemon reads as "use the global one".
  assert.deepEqual(worktreeDirDraft("/work/trees", ""), { changed: true, value: "" });
  // With a remote runtime the override does not apply: nothing typed is a change, or sent.
  assert.deepEqual(worktreeDirDraft(null, "/work/trees", true), { changed: false, value: "/work/trees" });
  assert.deepEqual(worktreeDirDraft("/work/trees", "", true), { changed: false, value: "" });
});

test("the update path sends the override only for a local runtime, as the notice says", () => {
  const window = read("environments/EnvironmentWindow.tsx");
  assert.match(window, /worktreeDirDraft\(environment\.worktree_dir, worktreeDir, isRemote\(runtime\)\)\.changed/);
  assert.match(window, /worktreeDirDraft\(environment\?\.worktree_dir, worktreeDir, isRemote\(runtime\)\)\.changed/);
  assert.match(window, /worktreeDir\.trim\(\) && !isRemote\(runtime\)/);
});

test("the environment window shows and sends the worktree folder override beside the existing-worktrees switch", () => {
  const fields = read("panels/EnvironmentRuntimeFields.tsx");
  assert.ok(fields.indexOf("label={WORKTREE_LABELS.projectWorktrees}") < fields.indexOf("label={WORKTREE_LABELS.override}"));
  assert.match(fields, /placeholder=\{worktreeOverridePlaceholder\(inheritedWorktreePath\)\}/);
  assert.match(fields, /remoteWorktreeNotice\(isRemote\(draft\), worktreeDir\)/);
  const window = read("environments/EnvironmentWindow.tsx");
  assert.match(window, /worktree_dir: worktreeDir\.trim\(\)/);
  // The placeholder is the location the daemon's resolver reports.
  assert.match(window, /"worktrees\.location"/);
  assert.match(window, /inheritedWorktreePath=\{inheritedWorktreePath\}/);
  const newSession = read("panels/NewSessionPanel.tsx");
  assert.match(newSession, /label=\{WORKTREE_LABELS\.newSession\}/);
});

test("the worktree folder override is labelled as one, inherits Settings → Worktrees, and says so on a remote runtime", () => {
  assert.equal(WORKTREE_LABELS.override, "Worktree folder override");
  assert.match(WORKTREE_LABELS.overrideHint, /Settings → Worktrees/);
  assert.doesNotMatch(WORKTREE_LABELS.overrideHint, /Settings → Sessions/);
  assert.equal(worktreeOverridePlaceholder("<repo>/.worktrees/<branch>"), "Inherited: <repo>/.worktrees/<branch>");
  assert.match(worktreeOverridePlaceholder(null), /Settings → Worktrees/);
  assert.equal(remoteWorktreeNotice(false, "/trees"), null);
  assert.match(remoteWorktreeNotice(true, " /trees ") ?? "", /\/trees is not saved/);
  assert.ok(remoteWorktreeNotice(true, ""));
});

test("the three worktree controls have distinct labels that say what each does", () => {
  const registry = readFileSync(new URL("../../../crates/imperium-config/src/registry/table.rs", import.meta.url), "utf8");
  const mode = /choice\("worktrees\.mode", "([^"]+)"/.exec(registry)?.[1];
  assert.ok(mode && /new sessions/.test(mode), mode);
  assert.equal(WORKTREE_LABELS.newSession, "Start in a new worktree");
  assert.equal(WORKTREE_LABELS.projectWorktrees, "Use the repositories' existing worktrees");
  assert.match(WORKTREE_LABELS.newSessionHint, /new git worktree/);
  assert.equal(new Set([mode, WORKTREE_LABELS.newSession, WORKTREE_LABELS.projectWorktrees]).size, 3);
});

test("the Sessions section starts each choice on Follow Settings and sends a whole record", () => {
  const blank = sessionsDraftOf(undefined);
  assert.deepEqual(blank, { mode: "", profile: "", codeMode: "" });
  assert.equal(sessionsChanged(undefined, blank), false);
  assert.deepEqual(sessionsRecord(blank), {});
  const saved = { mode: "code" as const, profile: "consul", code_mode: "auto" as const };
  const draft = sessionsDraftOf(saved);
  assert.equal(sessionsChanged(saved, draft), false);
  assert.deepEqual(sessionsRecord(draft), saved);
  assert.equal(sessionsChanged(saved, { ...draft, mode: "" }), true, "back to Settings is a change to save");
  assert.deepEqual(sessionsRecord({ ...draft, mode: "", profile: "" }), { code_mode: "auto" });
  assert.equal(followLabel("Code"), "Follow Settings (now: Code)");
  assert.equal(builtInMode(false, true), "code");
  assert.equal(builtInMode(true, true), "chat", "Home");
  assert.equal(builtInMode(false, false), "chat", "Ratio off");
});

test("a missing script worker is read from the setting's description", () => {
  assert.equal(workerMissing("Offer run_script. Not available: the worker is not installed."), "Not available: the worker is not installed.");
  assert.equal(workerMissing("Offer run_script."), null);
  assert.equal(workerMissing(undefined), null);
});

test("the Sessions part renders its three choices and the way to the Ratio switch", () => {
  const source = read("environments/window/SessionsSection.tsx");
  for (const control of ['label="New sessions start in"', 'label="Ratio profile"', 'label="Code mode (agents may run small scripts)"', "Open Settings"])
    assert.ok(source.includes(control), control);
});

test("Sessions is a section of its own, listed with its icon and drawn only when open", () => {
  assert.deepEqual(sectionsFor({ creating: true, builtin: false }).find((section) => section.id === "sessions"), { id: "sessions", label: "Sessions" });
  assert.match(read("environments/window/WindowChrome.tsx"), /\n  sessions: MessagesSquare,/);
  assert.match(read("environments/window/WindowSections.tsx"), /current\.id === "sessions" && \(\s*<SessionsSection /);
});

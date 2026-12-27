// The one agent form: what creating and editing send, when leaving must ask, the tool pickers, the
// folder warning and the model default's rule. Rendered to markup where a component is involved.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { EnvironmentAgent } from "@imperium/protocol";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { agentDraftOf, agentFormDirty, agentSaveCall, folderWarning, pickerRows, saveAgentDraft, togglePicked } = await import("../src/sessions/agentForm.ts");
const { AccessPicker, RunSettingsFields, effortOptions, modeOptions } = await import("../src/panels/agents/AgentFields.tsx");
const { agentModelOptions, NO_AGENT_MODELS } = await import("../src/panels/agents/AgentModel.tsx");

const saved = {
  id: "a1",
  name: "Planner",
  role: "Plan",
  session_id: null,
  initiative: "off",
  permissions: { mcp: "named", mcp_servers: ["gone"], plugins: "all", plugin_names: [], local_files_only: false },
} as unknown as EnvironmentAgent;

test("initiative, mode, effort and a first task are set while creating", () => {
  const draft = { ...agentDraftOf(null), name: "Planner", initiative: "suggest" as const, mode: "plan", effort: "high", firstTask: " map the work " };
  const { method, params } = agentSaveCall(draft, null);
  assert.equal(method, "environments.agent_create");
  assert.deepEqual(
    [params.initiative, params.permission_mode, params.effort, params.first_task],
    ["suggest", "plan", "high", "map the work"],
  );
});

test("mode and effort offer to follow the global setting and name the value in force", () => {
  assert.equal(modeOptions("default", "")[0]?.label, "Follow the global setting (Ask by rules)");
  assert.equal(effortOptions("medium")[0]?.label, "Follow the global setting (Medium effort)");
  const draft = { ...agentDraftOf({ ...saved, permission_mode: "plan", effort: "low" }), mode: "", effort: "" };
  const { params } = agentSaveCall(draft, { ...saved, permission_mode: "plan", effort: "low" });
  assert.deepEqual([params.permission_mode, params.effort], ["follow", "follow"]);
});

test("changing initiative only changes the draft until Save", () => {
  const draft = { ...agentDraftOf(saved), initiative: "act" as const };
  assert.equal(agentFormDirty(agentDraftOf(saved), saved), false);
  assert.equal(agentFormDirty(draft, saved), true);
  assert.equal(agentSaveCall(draft, saved).params.initiative, "act");
  assert.equal(agentSaveCall(agentDraftOf(saved), saved).params.initiative, undefined);
  const markup = renderToStaticMarkup(
    createElement(RunSettingsFields, { draft, onDraft: () => {}, global: { mode: null, effort: null, expiry: 30 } }),
  );
  assert.match(markup, /Initiative/);
  assert.match(markup, /Empty uses the setting: 30 minutes/);
});

test("every field counts as unsaved, so leaving asks", () => {
  for (const change of [{ mode: "plan" }, { effort: "max" }, { expiry: "5" }, { role: "Other" }]) {
    assert.equal(agentFormDirty({ ...agentDraftOf(saved), ...change }, saved), true, JSON.stringify(change));
  }
  assert.equal(agentFormDirty({ ...agentDraftOf(null), firstTask: "go" }, null), true);
  assert.equal(agentFormDirty(agentDraftOf(null), null), false);
});

test("installed names are picked, and a saved name that is gone stays, marked", () => {
  assert.deepEqual(pickerRows(["github"], "gone"), [
    { name: "github", checked: false, missing: false },
    { name: "gone", checked: true, missing: true },
  ]);
  assert.equal(togglePicked("gone", "github", true), "gone, github");
  const markup = renderToStaticMarkup(
    createElement(AccessPicker, {
      label: "MCP servers",
      access: "named",
      names: "gone",
      installed: ["github"],
      disabled: false,
      onAccess: () => {},
      onNames: () => {},
    }),
  );
  assert.match(markup, /type="checkbox"/);
  assert.match(markup, /missing: not installed/);
  // An edit that leaves the picks alone does not send them.
  assert.equal(agentSaveCall({ ...agentDraftOf(saved), role: "x" }, saved).params.permissions, undefined);
});

test("an environment without an existing folder warns", () => {
  assert.match(folderWarning([], null) ?? "", /no folder/);
  assert.match(folderWarning(["/a"], ["/a"]) ?? "", /None of this environment's folders exists/);
  assert.equal(folderWarning(["/a"], []), null);
  assert.equal(folderWarning(["/a"], null), null);
});

test("the default model option states which model is used", () => {
  const [option] = agentModelOptions(NO_AGENT_MODELS, "");
  assert.match(option?.description ?? "", /keeps its model.*both are local or both hosted/);
});

test("a failed save keeps the form and reports the error", async () => {
  const draft = { ...agentDraftOf(null), name: "Planner" };
  let savedTimes = 0;
  const errors: string[] = [];
  await saveAgentDraft(draft, [], () => Promise.reject(new Error("refused")), () => (savedTimes += 1), (error) => errors.push(error));
  await saveAgentDraft({ ...draft, expiry: "soon" }, [], () => Promise.resolve(1), () => (savedTimes += 1), (error) => errors.push(error));
  assert.equal(savedTimes, 0);
  assert.equal(errors[0], "refused");
  assert.match(errors[1] ?? "", /Request expiry/);
  assert.equal(draft.name, "Planner");
});

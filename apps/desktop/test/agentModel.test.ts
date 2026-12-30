// An agent's model in the Agents section: the select in its form (the composer's model list, a
// keyboard-reachable listbox button under the "Model" label) and the effective model on its row.
// Rendered to markup, without a window; the .tsx module is compiled by the UI package's loader.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { LocalModelRow, ModelRow } from "@imperium/protocol";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { AgentModelBadge, AgentModelField, NO_AGENT_MODELS, agentModelLabels, agentModelOptions, effectiveModelLabel, readAgentModels } = await import("../src/panels/agents/AgentModel.tsx");

const row = (id: string, spec: string, alias: string | null = null): ModelRow =>
  ({ id, spec, alias, enabled: true, endpoint_configured: true, location: "cloud", tier: "standard" }) as unknown as ModelRow;

const choices = {
  models: [row("fast", "fake:fast"), row("deep", "fake:deep", "Deep thinker")],
  local: [] as LocalModelRow[],
  defaultModel: "fast",
  sessionModels: { s1: "fake:deep" },
};

test("the form offers the default first, then the composer's models", () => {
  const options = agentModelOptions(choices, "");
  assert.deepEqual(options.map((option) => option.value), ["", "fake:fast", "fake:deep"]);
  assert.equal(options[0]?.label, "Default model (fast)");
  // A saved table id or alias shows as the model it names; an unknown name stays listed.
  assert.equal(agentModelOptions(choices, "Deep thinker").length, 3);
  assert.ok(agentModelOptions(choices, "gone:model").some((option) => option.value === "gone:model"));
});

test("the model select is a labelled listbox button, reachable by keyboard", () => {
  const markup = renderToStaticMarkup(createElement(AgentModelField, { value: "deep", choices, onChange: () => {} }));
  const id = /<label class="field-label" for="([^"]+)">Model<\/label>/.exec(markup)?.[1];
  assert.ok(id, markup);
  const button = /<button[^>]*>/.exec(markup)?.[0] ?? "";
  assert.ok(button.includes(`id="${id}"`), markup);
  assert.match(button, /type="button"/);
  assert.match(button, /aria-haspopup="listbox"/);
  assert.doesNotMatch(button, /tabindex="-1"|disabled/);
  assert.match(markup, /Deep thinker/);
});

test("the row shows the effective model", () => {
  const label = (model: string | undefined, session_id: string | null) => effectiveModelLabel(choices, { model, session_id });
  assert.equal(label("deep", null), "Deep thinker");
  // A running session's model wins over the agent's choice (a switch in the session footer).
  assert.equal(label("fake:fast", "s1"), "Deep thinker");
  // An agent that could not start runs nothing: its choice, not its old session's model.
  assert.equal(effectiveModelLabel(choices, { model: "fake:fast", session_id: "s1", start_error: "no key" }), "fast");
  // No session model listed: the choice.
  assert.equal(label("fake:fast", "s2"), "fast");
  // No choice of its own: what its session was switched to, else the default.
  assert.equal(label(undefined, "s1"), "Deep thinker");
  assert.equal(label(undefined, "s2"), "Default model (fast)");
  const markup = renderToStaticMarkup(createElement(AgentModelBadge, { agent: { model: "deep", session_id: null }, choices }));
  assert.match(markup, /Deep thinker/);
});

const localRow = (id: string, enabled: boolean): LocalModelRow => ({ id, runtime: "llamacpp", alias: null, enabled, problem: null }) as unknown as LocalModelRow;

test("local models stand under On this computer, hosted ones under Hosted, favourites first", () => {
  const options = agentModelOptions(
    { ...choices, local: [localRow("tiny-on", true), localRow("tiny-off", false), localRow("zest", true)] },
    "",
    { "llamacpp:zest": "favourite", "fake:deep": "favourite" },
  );
  assert.deepEqual(
    options.map((option) => [option.group ?? "", option.value]),
    [
      ["", ""],
      ["On this computer", "llamacpp:zest"],
      ["On this computer", "llamacpp:tiny-on"],
      ["Hosted", "fake:deep"],
      ["Hosted", "fake:fast"],
    ],
  );
});

test("one read that fails keeps the lists that loaded and says which is missing", async () => {
  const call = async <T,>(method: string): Promise<T> => {
    if (method === "session.list") throw new Error("unknown method");
    if (method === "models.list") return { models: choices.models } as T;
    return { models: [localRow("tiny-on", true)], default_model: "fast" } as T;
  };
  const read = await readAgentModels(call, NO_AGENT_MODELS);
  assert.equal(read.choices.models.length, 2);
  assert.equal(read.choices.local.length, 1);
  assert.equal(read.failed, "Could not load the models that running agents are on: unknown method");
});

test("a list that fails a second time keeps what it had", async () => {
  const call = async <T,>(method: string): Promise<T> => {
    if (method === "models.local") throw new Error("busy");
    return (method === "models.list" ? { models: [] } : { sessions: [{ session_id: "s1", model: "fake:deep" }] }) as T;
  };
  const read = await readAgentModels(call, { ...choices, local: [localRow("tiny-on", true)] });
  assert.equal(read.choices.local.length, 1);
  assert.equal(read.choices.defaultModel, "fast");
  assert.deepEqual(read.choices.models, []);
  assert.equal(read.failed, "Could not load the local models: busy");
});

test("an agent's model that was switched off reads by its name with off, not as a bare spec", () => {
  const options = agentModelOptions({ ...choices, local: [localRow("tiny-off", false)] }, "llamacpp:tiny-off");
  assert.equal(options.find((option) => option.value === "llamacpp:tiny-off")?.label, "tiny-off (off)");
});

test("shared agent badges preserve alias precedence, switched-off models and unknown sessions", () => {
  const list = {
    ...choices,
    models: [...choices.models, row("second", "fake:deep", "Duplicate")],
    local: [{ ...localRow("tiny", false), alias: "Tiny" }],
    sessionModels: { s1: "llamacpp:tiny", s2: "unlisted" },
  };
  const labelOf = agentModelLabels(list);
  assert.equal(effectiveModelLabel(list, { model: "second", session_id: null }, labelOf), "Deep thinker");
  assert.equal(effectiveModelLabel(list, { session_id: "s1" }, labelOf), "Tiny (off)");
  assert.equal(effectiveModelLabel(list, { session_id: "s2" }, labelOf), "unlisted");
  assert.equal(effectiveModelLabel(list, { session_id: null }, labelOf), "Default model (fast)");
});

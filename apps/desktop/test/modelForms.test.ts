// Render both forms through the same TSX loader as the agent model picker.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { LocalModelConfig, TableModelConfig } from "@imperium/protocol";
import { EMPTY_LOCAL, EMPTY_TABLE } from "../src/models/modelConfigDrafts.ts";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { LocalForm } = await import("../src/models/LocalForm.tsx");
const { TableForm } = await import("../src/models/TableForm.tsx");

const shared = {
  on: true,
  defaultChoice: null,
  onResetAll: () => {},
  onChange: () => {},
  previewError: "Invalid context",
};

test("a local model shows its id and offers metadata only for an empty card", () => {
  const model = {
    id: "local-test",
    runtime: "llamacpp",
    metadata_card: "Imported description",
    saved: { alias: null },
    effective: { context: 4096, pool_tokens: 4096, extra_args: [], cache_type_k: "f16", cache_type_v: "f16", flash_attn: "auto" },
    placement: "gpu",
    expert_layers: null,
  } as unknown as LocalModelConfig;
  const render = (card: string) => renderToStaticMarkup(createElement(LocalForm, {
    ...shared, model, draft: { ...EMPTY_LOCAL, card }, defaults: model.effective,
    cacheTypes: [], draftChoices: [], preview: null, updating: false, onSwitch: () => {},
  }));
  const markup = render("");
  assert.match(markup, /placeholder="local-test"/);
  assert.match(markup, /copy into the card/);
  assert.match(markup, /Imported description/);
  assert.doesNotMatch(render("custom"), /copy into the card/);
  assert.match(markup, /Reset model.*Invalid context/);
});

test("a table model retains its configured alias and card defaults", () => {
  const row = {
    id: "hosted-test",
    spec: "provider:model",
    saved: { alias: null, card: null, enabled: null },
    effective: { alias: "Display name", card: "Configured notes", tier: "standard", tags: [] },
    endpoint_configured: true,
  } as unknown as TableModelConfig;
  const markup = renderToStaticMarkup(createElement(TableForm, {
    ...shared, row, draft: EMPTY_TABLE, local: [], modelOff: false,
  }));
  assert.match(markup, /placeholder="Display name"/);
  assert.match(markup, /placeholder="Configured notes"/);
  assert.match(markup, /Reset model.*Invalid context/);
  assert.doesNotMatch(markup, /copy into the card/);
});

import assert from "node:assert/strict";
import { test } from "node:test";
import type { LocalModelRow, ModelRow } from "@imperium/protocol";
await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { whereRuns } = await import("../src/panels/ModelSelect.tsx");

test("a model is shown as local only when it is known to run here", () => {
  const models = [{ spec: "ollama:x", location: "local" } as unknown as ModelRow];
  const local = [{ runtime: "llamacpp", id: "q" } as LocalModelRow];
  assert.equal(whereRuns("ollama:x", models, local), "Local");
  assert.equal(whereRuns("llamacpp:q", models, local), "Local");
  assert.equal(whereRuns("cloudy:big", models, local), "Hosted: cloudy");
});

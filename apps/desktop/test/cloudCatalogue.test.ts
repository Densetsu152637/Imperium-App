// The Imperium Cloud model picker's logic (src/models/cloudCatalogue.ts) and the rules its files
// keep: every price is the daemon's own string, never a bare dollar sign, and the add is the
// user's own call.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import type { CloudCatalogueModel, CloudCatalogueResult } from "@imperium/protocol";

import {
  addCloudModel,
  anyRouteTrains,
  capabilityLabels,
  catalogueNote,
  contextLabel,
  filterCatalogue,
  fetchOnOpen,
  isCloudSpec,
  loadCatalogue,
  priceLine,
  routeLine,
  SIGNED_OUT_NOTE,
  startingTier,
} from "../src/models/cloudCatalogue.ts";

import { appSource } from "./appSource.ts";

const src = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");

const model = (over: Partial<CloudCatalogueModel> = {}): CloudCatalogueModel => ({
  id: "anthropic/claude-test",
  spec: "imperium:anthropic/claude-test",
  owned_by: "anthropic",
  context_window: 200_000,
  max_output: 16_000,
  tools: true,
  vision: true,
  reasoning: true,
  prompt_caching: true,
  tags: ["vision", "reasoning"],
  suggested_tier: "strong",
  pricing: {
    currency: "AUD",
    price_version: "2026-11-29",
    input_micro_per_mtok: 3_000_000,
    cached_input_micro_per_mtok: 300_000,
    output_micro_per_mtok: 15_000_000,
    reasoning_micro_per_mtok: 15_000_000,
    input_display: "A$3.00",
    cached_input_display: "A$0.30",
    output_display: "A$15.00",
    reasoning_display: "A$15.00",
  },
  data_policy: [{ provider: "anthropic", trains_on_data: false, retention_days: 0, zdr: true, regions: ["us", "eu"] }],
  added: false,
  ...over,
});

test("the catalogue is asked for with `opened`, and the add sends only the id and the tier", async () => {
  const calls: Array<[string, unknown]> = [];
  const call = async <T>(method: string, params?: unknown): Promise<T> => {
    calls.push([method, params]);
    return { row_id: "claude-test", spec: "imperium:anthropic/claude-test" } as T;
  };
  await loadCatalogue(call, true);
  await loadCatalogue(call, false);
  await addCloudModel(call, model(), "frontier");
  assert.deepEqual(calls, [
    ["cloud.catalogue", { opened: true }],
    ["cloud.catalogue", { opened: false }],
    ["cloud.add_model", { id: "anthropic/claude-test", tier: "frontier" }],
  ]);
});

test("opening the picker asks for the catalogue exactly once, however often the app re-renders", async () => {
  // The picker runs `fetchOnOpen` from an effect with no dependencies, holding `call` in a ref.
  const picker = src("panels/CloudModelPicker.tsx");
  assert.match(picker, /useEffect\(\(\) => fetchOnOpen\(callRef\.current, [^\n]*\), \[\]\);/);
  assert.doesNotMatch(picker, /loadCatalogue/);
  const asked: unknown[] = [];
  const call = async <T>(method: string, params?: unknown): Promise<T> => {
    asked.push([method, params]);
    return { signed_in: true, models: [] } as T;
  };
  const seen: unknown[] = [];
  const cancel = fetchOnOpen(call, (result) => seen.push(result), () => assert.fail("no failure"));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(asked, [["cloud.catalogue", { opened: true }]]);
  assert.equal(seen.length, 1);
  // Cancelled before the answer: nothing is delivered.
  const late = fetchOnOpen(call, (result) => seen.push(result), () => undefined);
  late();
  cancel();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(seen.length, 1);
  // The app hands the picker one caller per connection, not a new function each render.
  assert.match(appSource(), /const cloudCall = useMemo\(\(\) => \(client \?.*\), \[client\]\);/);
  assert.match(appSource(), /call=\{cloudCall\}/);
});

test("model-table prices are US dollars, never a bare dollar sign", () => {
  assert.match(src("panels/ModelsPanel.tsx"), /`US\$\$\{row\.input_usd_per_mtok \?\? 0\} \/ US\$\$\{row\.output_usd_per_mtok \?\? 0\}`/);
});

test("the picker starts on the tier the daemon suggests", () => {
  assert.equal(startingTier(model({ suggested_tier: "basic" })), "basic");
  assert.equal(startingTier(model()), "strong");
});

test("a cloud spec is one on the imperium endpoint", () => {
  assert.equal(isCloudSpec("imperium:openai/gpt-test"), true);
  assert.equal(isCloudSpec("hosted:big"), false);
  assert.equal(isCloudSpec("llamacpp:qwen"), false);
});

test("the filter matches every word in the id, provider or capabilities", () => {
  const models = [model(), model({ id: "community/open-test", owned_by: "community", vision: false, reasoning: false, tags: [] })];
  assert.deepEqual(filterCatalogue(models, "").map((m) => m.id), ["anthropic/claude-test", "community/open-test"]);
  assert.deepEqual(filterCatalogue(models, "claude").map((m) => m.id), ["anthropic/claude-test"]);
  assert.deepEqual(filterCatalogue(models, "COMMUNITY test").map((m) => m.id), ["community/open-test"]);
  assert.deepEqual(filterCatalogue(models, "vision").map((m) => m.id), ["anthropic/claude-test"]);
  assert.deepEqual(filterCatalogue(models, "nothing here"), []);
});

test("sizes, capabilities and routes read in plain words", () => {
  assert.equal(contextLabel(200_000), "200K tokens");
  assert.equal(contextLabel(1_000_000), "1M tokens");
  assert.equal(contextLabel(131_072), "131.1K tokens");
  assert.equal(contextLabel(512), "512 tokens");
  assert.deepEqual(capabilityLabels(model()), ["tools", "images", "reasoning", "prompt caching"]);
  assert.deepEqual(capabilityLabels(model({ tools: false, vision: false, reasoning: false, prompt_caching: false })), []);
});

test("the data policy of each route says training, retention and regions", () => {
  assert.equal(routeLine(model().data_policy[0]), "anthropic: does not train on your data; zero data retention; regions: us, eu");
  assert.equal(
    routeLine({ provider: "community", trains_on_data: true, retention_days: 30, zdr: false, regions: [] }),
    "community: trains on your data; keeps data 30 days; regions not stated",
  );
  assert.equal(
    routeLine({ provider: "p", trains_on_data: false, retention_days: 1, zdr: false, regions: ["au"] }),
    "p: does not train on your data; keeps data 1 day; regions: au",
  );
  assert.equal(
    routeLine({ provider: "p", trains_on_data: false, retention_days: null, zdr: false, regions: ["au"] }),
    "p: does not train on your data; retention not stated; regions: au",
  );
  assert.equal(anyRouteTrains(model()), false);
  assert.equal(
    anyRouteTrains(model({ data_policy: [...model().data_policy, { provider: "x", trains_on_data: true, retention_days: null, zdr: false, regions: [] }] })),
    true,
  );
});

test("prices are the daemon's strings with their currency symbol", () => {
  assert.equal(priceLine(model()), "A$3.00 in, A$15.00 out per million tokens");
  const usd = model({ pricing: { ...model().pricing, currency: "USD", input_display: "US$3.00", output_display: "US$15.00" } });
  assert.equal(priceLine(usd), "US$3.00 in, US$15.00 out per million tokens");
});

test("no bare dollar sign in the picker's files: amounts are never formatted in the app", () => {
  for (const file of ["models/cloudCatalogue.ts", "panels/CloudModelPicker.tsx", "panels/ModelsPanel.tsx"]) {
    // `A$` and `US$` in a comment, and `${` in a template, are not amounts.
    const code = src(file)
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/\/\/.*$/gm, "")
      .replace(/\$\{/g, "");
    const bare = [...code.matchAll(/\$/g)].filter((match) => {
      const before = code.slice(Math.max(0, match.index - 2), match.index);
      return !(before.endsWith("A") || before.endsWith("US"));
    });
    assert.equal(bare.length, 0, `${file}: ${bare.length} bare dollar signs`);
  }
});

test("the picker adds through the app's own connection and reads through the webview's", () => {
  const picker = src("panels/CloudModelPicker.tsx");
  assert.match(picker, /addCloudModel\(callAsUser,/);
  assert.match(picker, /fetchOnOpen\(callRef\.current,/);
  const app = appSource();
  assert.match(app, /callAsUser=\{\(method, params\) => userCaller\.call\(method, params \?\? \{\}\)\}/);
});

test("the note says why the list is empty or old", () => {
  const base: Pick<CloudCatalogueResult, "signed_in" | "stale" | "error" | "models"> = { signed_in: true, stale: false, error: null, models: [] };
  assert.equal(catalogueNote({ ...base, signed_in: false }), SIGNED_OUT_NOTE);
  assert.equal(catalogueNote(base), null);
  assert.match(catalogueNote({ ...base, error: "Imperium Cloud answered 500" }) ?? "", /^Could not fetch the catalogue: Imperium Cloud answered 500$/);
  assert.match(catalogueNote({ ...base, error: "x", stale: true }) ?? "", /^Could not refresh the catalogue, so this is the last one fetched: x$/);
});

test("signed out, the picker offers the dialog in place and names no command line or Connectors", () => {
  assert.doesNotMatch(SIGNED_OUT_NOTE, /imperium cloud|command|Connectors/i);
  assert.match(src("panels/CloudModelPicker.tsx"), /<CloudSignInRow caller=\{signInCaller\} signedIn=\{false\}/);
});

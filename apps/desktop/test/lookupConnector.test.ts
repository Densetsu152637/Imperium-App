// The built-in reference lookup in Connectors and first run (connectors/lookup.ts and
// LookupEntry.tsx): rendered to static markup, and its calls made against a stubbed daemon.

import "../../../packages/ui/test/register.mjs";

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { LookupPack } from "@imperium/protocol";

import { coreToInstall, installCore, installPack, isLookupRow, type PackCall } from "../src/connectors/lookup.ts";
import { TOUR_STEPS } from "../src/tour/tourSteps.ts";

const { LookupEntry } = await import("../src/connectors/LookupEntry.tsx");

const pack = (over: Partial<LookupPack> = {}): LookupPack => ({
  id: "wordnet",
  version: "3.1",
  licence: "LicenseRef-WordNet-3.1",
  attribution: "WordNet 3.1 by Princeton University",
  bytes: 16 * 1024 * 1024,
  digest: "aa",
  url: "https://example.invalid/wordnet",
  core: true,
  installed: false,
  ...over,
});

type Props = Parameters<typeof LookupEntry>[0];
const markup = (over: Partial<Props> = {}) =>
  renderToStaticMarkup(
    createElement(LookupEntry, { state: "off", packs: [pack()], onToggle: () => {}, onInstallCore: () => {}, onInstall: () => {}, onRemove: () => {}, ...over }),
  );

/** A daemon that records what it is asked to do. */
function daemon() {
  const calls: { method: string; params: unknown }[] = [];
  const call: PackCall = async (method, params) => {
    calls.push({ method, params });
    return { packs: [] };
  };
  return { calls, call };
}

test("the built-in entry shows its packs with version, licence, attribution, size and a switch", () => {
  const shown = markup();
  for (const text of ["wordnet", "3.1", "LicenseRef-WordNet-3.1", "Princeton", "16.0 MB", "Reference lookup enabled"]) {
    assert.ok(shown.includes(text), text);
  }
  assert.ok(!/Edit|Test/.test(shown.replace(/<[^>]*>/g, " ")), "no edit or test");
});

test("with nothing installed it says so and offers Install, which only a press calls", () => {
  const shown = markup();
  assert.match(shown, /not installed/);
  assert.match(shown, />Install</);
  assert.match(markup({ packs: [pack({ url: "", bytes: 0 })] }), /not published yet/);
  assert.equal(coreToInstall([pack({ url: "" }), pack({ installed: true }), pack({ core: false })]).length, 0);
});

test("the core set installs without a question; another pack is asked about before any call", async () => {
  const { calls, call } = daemon();
  await installCore(call);
  assert.deepEqual(calls, [{ method: "lookup.install", params: { packs: [], licences_accepted: [] } }]);

  const extra = pack({ id: "mdn", core: false });
  calls.length = 0;
  assert.equal(await installPack(call, extra, async () => false), null);
  assert.equal(calls.length, 0);
  await installPack(call, extra, async () => true);
  assert.deepEqual(calls[0].params, { packs: ["mdn"], licences_accepted: ["mdn"] });
});

test("first run has a step for the packs, and only the built-in row is taken out of the servers", () => {
  assert.ok(TOUR_STEPS.some((step) => step.lookup));
  assert.ok(isLookupRow({ name: "imperium_lookup", builtin: true }));
  assert.ok(!isLookupRow({ name: "imperium_lookup" }));
});

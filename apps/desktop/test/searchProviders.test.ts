// Which key and address rows Settings → Web and search shows.

import assert from "node:assert/strict";
import { test } from "node:test";

import { fallbacksOf, isProviderKey, providersInUse, visibleSearchRows } from "../src/settings/searchProviders.ts";

const KEYS = ["web.searxng_url", "web.api_key", "web.brave_key", "web.tavily_key", "web.kagi_key", "web.exa_key"];

function entries(search: string, fallback: string[] = [], values: Record<string, string> = {}) {
  return [
    { key: "web.search", value: search },
    { key: "web.search_fallback", value: fallback },
    ...KEYS.map((key) => ({ key, value: values[key] ?? null })),
  ];
}

const shown = (list: ReturnType<typeof entries>) => visibleSearchRows(list).map((row) => [row.key, row.inUse]);

test("a new install shows no key or address row", () => {
  assert.deepEqual(shown(entries("local")), []);
  assert.deepEqual(shown(entries("none")), []);
});

test("the chosen provider and each fallback show their own row, in that order", () => {
  assert.deepEqual(shown(entries("brave")), [["web.brave_key", true]]);
  assert.deepEqual(shown(entries("searxng")), [["web.searxng_url", true]]);
  assert.deepEqual(shown(entries("exa", ["kagi", "local", "tavily"])), [
    ["web.exa_key", true],
    ["web.kagi_key", true],
    ["web.tavily_key", true],
  ]);
});

test("a value that is set stays visible after those in use, with its provider", () => {
  const rows = visibleSearchRows(entries("brave", [], { "web.tavily_key": "my-tavily", "web.kagi_key": "" }));
  assert.deepEqual(rows, [
    { key: "web.brave_key", provider: "brave", inUse: true, set: false },
    { key: "web.tavily_key", provider: "tavily", inUse: false, set: true },
  ]);
});

test("the shared key shows only when set, in use when a provider that takes it is", () => {
  assert.deepEqual(shown(entries("tavily")), [["web.tavily_key", true]]);
  assert.deepEqual(shown(entries("tavily", [], { "web.api_key": "shared" })), [
    ["web.tavily_key", true],
    ["web.api_key", true],
  ]);
  assert.deepEqual(shown(entries("searxng", [], { "web.api_key": "shared" })), [
    ["web.searxng_url", true],
    ["web.api_key", false],
  ]);
});

test("only rows the daemon lists are shown, and each provider counts once", () => {
  assert.deepEqual(visibleSearchRows([{ key: "web.search", value: "brave" }]), []);
  assert.deepEqual(providersInUse(entries("brave", ["brave", "exa"])), ["brave", "exa"]);
  assert.deepEqual(fallbacksOf([{ key: "web.search_fallback", value: null }]), []);
  assert.equal(isProviderKey("web.exa_key"), true);
  assert.equal(isProviderKey("web.api_key"), false);
});

// When the new-session view suggests Imperium's own model (src/models/houseModels.ts).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { foundBesides, houseModelSuggestion, type ModelInventory } from "../src/models/houseModels.ts";

const none: ModelInventory = { hostedConfigured: 0, localFound: 0, defaultModel: null, loaded: true };
const house = { name: "Fixture", size_bytes: 1, unmet: [], installed: false, installing: false, error: null };

test("the suggestion shows with no models, and only then, with what the daemon offers", () => {
  assert.deepEqual(houseModelSuggestion(none, false, house), [house]);
  assert.equal(houseModelSuggestion({ ...none, localFound: 1 }, false, house), null);
  assert.equal(houseModelSuggestion({ ...none, hostedConfigured: 1 }, false, house), null);
  assert.equal(houseModelSuggestion({ ...none, defaultModel: "llamacpp:x" }, false, house), null);
  assert.equal(houseModelSuggestion({ ...none, loaded: false }, false, house), null);
  assert.equal(houseModelSuggestion(none, true, house), null);
});

test("with nothing offered the suggestion is the card without a model", () => {
  assert.deepEqual(houseModelSuggestion(none, false, null), []);
  assert.deepEqual(houseModelSuggestion(none, false, { ...house, name: null }), []);
});

test("no file of the house package ends its own suggestion, downloaded or broken off", () => {
  // Whether the package is installed does not matter: a broken-off download leaves finished files.
  assert.equal(foundBesides([{ path: "/d/house/princeps/w.gguf" }]), 0);
  assert.equal(foundBesides([{ path: "C:\\d\\house\\princeps\\w.gguf" }]), 0);
  assert.equal(foundBesides([{ path: "/d/house/princeps/w.gguf" }, { path: "C:\\m\\other.gguf" }]), 1);
});

test("both views draw the one card, and the desktop names no download source", () => {
  const read = (file: string) => readFileSync(new URL(`../src/${file}`, import.meta.url), "utf8");
  for (const view of ["panels/NewSessionPanel.tsx", "models/local/LocalOverview.tsx"]) {
    assert.match(read(view), /<PrincepsCard[\s>]/, view);
    assert.match(read(view), /useHouse\(client\)/, view);
  }
  for (const file of ["models/houseModels.ts", "models/local/PrincepsCard.tsx", "models/local/princeps.ts"]) {
    assert.doesNotMatch(read(file), /models\.download|models\.hf_files|repo:|https?:\/\//, file);
  }
  assert.match(read("models/local/PrincepsCard.tsx"), /"models\.house"/);
  // After a dismissal the Local models page offers the suggestion again.
  assert.match(read("models/local/LocalOverview.tsx"), /onSuggestAgain=\{dismissed \?/);
});

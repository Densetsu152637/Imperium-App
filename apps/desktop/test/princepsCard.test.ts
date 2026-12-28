// The Princeps card's rules (src/models/local/princeps.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { canInstall, houseState, offered } from "../src/models/local/princeps.ts";

const status = { name: "Fixture", size_bytes: 1024 ** 3, unmet: [], installed: false, installing: false, error: null };

test("no source, no card and no download", () => {
  assert.equal(offered(null), false);
  assert.equal(offered({ ...status, name: null }), false);
  assert.equal(canInstall({ ...status, name: null }), false);
});

test("Download needs a fitting package that is not there yet", () => {
  assert.equal(canInstall(status), true);
  assert.equal(canInstall({ ...status, unmet: ["Needs more memory."] }), false);
  assert.equal(canInstall({ ...status, installed: true }), false);
  assert.equal(canInstall({ ...status, installing: true }), false);
  assert.equal(houseState(status), "1.0 GiB download.");
});

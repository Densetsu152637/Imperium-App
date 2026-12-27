import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { cacheFor, loadStrip, pat, PetView } from "../src/views/PetCard.tsx";

const state = { pet_id: "galea", animation: "celebrating", frames: 2, durations: [100, 100], looping: true, since_unix_ms: 0, hidden: false };
const view = (connected: boolean, refused = false) => renderToStaticMarkup(createElement(PetView, { state, connected, refused, onPat: () => undefined }));

test("the card names the pet and its state, and offline keeps a disabled pat", () => {
  assert.match(view(true), /aria-label="galea: celebrating"/);
  assert.match(view(true), />Pat</);
  assert.match(view(false), /disabled=""/);
  assert.match(view(false), /Not connected/);
  assert.doesNotMatch(view(true, true), />Pat</);
});

test("a strip is fetched once, and never from another computer's cache", async () => {
  let calls = 0;
  const call = async () => ({ png_base64: String(++calls) });
  const first = await loadStrip(cacheFor("a"), call, "galea", "idle");
  assert.equal(await loadStrip(cacheFor("a"), call, "galea", "idle"), first);
  assert.notEqual(await loadStrip(cacheFor("b"), call, "galea", "idle"), first);
  assert.equal(calls, 2);
});

test("a tap sends pat, and a refusal removes the control", async () => {
  const sent: unknown[] = [];
  assert.equal(await pat(async (method, params) => sent.push([method, params])), true);
  assert.deepEqual(sent, [["pet.interact", { kind: "pat" }]]);
  assert.equal(await pat(async () => Promise.reject(Object.assign(new Error("no"), { code: -32005 }))), false);
});

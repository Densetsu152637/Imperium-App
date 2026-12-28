import assert from "node:assert/strict";
import { test } from "node:test";

import { readStylesheet } from "./stylesheet.ts";
import { addPaused, dropPaused, onPausedFound, pausedFound } from "../src/editor/lang/pausedList.ts";

test("a project is listed once, with its latest reason, until answered", () => {
  const first = addPaused([], { project: "/p", reason: "one" });
  const second = addPaused(first, { project: "/p", reason: "two" });
  assert.deepEqual(second, [{ project: "/p", reason: "two" }]);
  assert.deepEqual(dropPaused(second, "/p"), []);
});

test("a pause found by asking reaches the notice until it stops listening", () => {
  const seen: string[] = [];
  const stop = onPausedFound((paused) => seen.push(paused.project));
  pausedFound({ project: "/p", reason: "one" });
  stop();
  pausedFound({ project: "/q", reason: "two" });
  assert.deepEqual(seen, ["/p"]);
});

test("the notice takes the mouse in the corner stack, which lets clicks through", () => {
  const css = readStylesheet(new URL("../src/styles/primitives.css", import.meta.url));
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, selector, body]) => ({ selector, body }));
  const saying = (selector: string) => rules.filter((rule) => rule.selector.includes(selector)).map((rule) => rule.body).join("");
  assert.match(saying(".toast-host"), /pointer-events: none/);
  assert.match(saying(".toast-host > .lang-paused"), /pointer-events: auto/);
});

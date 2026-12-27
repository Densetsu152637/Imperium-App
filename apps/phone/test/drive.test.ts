import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { seenEnvironments } from "../src/views/Drive.tsx";
import { SessionView } from "../src/views/SessionView.tsx";

const summary = { session_id: "s", title: "t", project_dir: "/work/app", status: "working", environment_id: "e", reaches_further: false };
const client = { call: async () => ({}), subscribe: () => () => undefined };
const view = (interact: boolean, reaches_further = false) =>
  renderToStaticMarkup(
    createElement(SessionView, { summary: { ...summary, reaches_further } as never, client: client as never, interact, onBack: () => undefined }),
  );

test("a phone without interact sees no composer", () => {
  assert.doesNotMatch(view(false), /aria-label="Message"/);
});

test("an interact phone sees the composer, except in a session that reaches further", () => {
  assert.match(view(true), /aria-label="Message"/);
  assert.match(view(true), />Stop</);
  assert.doesNotMatch(view(true, true), /aria-label="Message"/);
});

test("a new session picks an environment already seen", () => {
  assert.deepEqual(seenEnvironments([summary, summary, { ...summary, environment_id: null }] as never), [{ value: "e", label: "app" }]);
});

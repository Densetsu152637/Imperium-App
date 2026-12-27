// The list of a session's task scopes (src/panels/FinishedTasks.tsx): stored text is plain text,
// every control has a name, and nothing is drawn without scopes. Run with `pnpm test`.

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";

import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

register("../../../packages/ui/test/tsx-hooks.mjs", import.meta.url);
const { FinishedTasksView } = await import("../src/panels/FinishedTasks.tsx");

const nothing = () => {};
const view = (list: object, recalled: object | null = null): string =>
  renderToStaticMarkup(
    createElement(FinishedTasksView, {
      list: list as never,
      recalled: recalled as never,
      onRecall: nothing,
      onMore: nothing,
      onClose: nothing,
      onPin: nothing,
    }),
  );

const list = { scopes: [{ id: "1", title: "read the logs", state: "ejected", tokens: 40 }], pins: ["1"] };

test("nothing is drawn without scopes", () => {
  assert.equal(view({ scopes: [], pins: [] }), "");
});

test("recalled text is inert and marked, and the controls are named", () => {
  const html = view(list, {
    id: "1",
    parts: ['<a href="http://x.invalid">[go](http://x.invalid)</a>'],
    truncated: true,
    untrusted: true,
    local_only: true,
  });
  assert.doesNotMatch(html, /<a /);
  assert.match(html, /&lt;a href=/);
  assert.match(html, /Untrusted text\./);
  assert.match(html, /For this computer only\./);
  assert.match(html, /aria-label="Recall read the logs"/);
  assert.match(html, /aria-pressed="true" aria-label="Pin read the logs"/);
  assert.match(html, /aria-label="Stored text of read the logs"/);
  assert.match(html, /Show more/);
});

test("a lost copy shows its message", () => {
  const html = view(list, { id: "1", parts: [], truncated: false, untrusted: true, local_only: true, missing: "its stored copy is gone" });
  assert.match(html, /role="status">its stored copy is gone/);
});

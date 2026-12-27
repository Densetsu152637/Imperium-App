// The agent page's line on keeping the machine awake.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { UnattendedView } = await import("../src/panels/agents/UnattendedSection.tsx");

const view = (keepAwake: { on: boolean; unavailable?: string }) =>
  renderToStaticMarkup(createElement(UnattendedView, { autostart: undefined, busy: false, error: null, onSet: () => {}, keepAwake }));

test("the page shows the setting and why it cannot work", () => {
  assert.match(view({ on: false }), /initiative\.keep_awake\): off/);
  assert.match(view({ on: true, unavailable: "no tool" }), /on\. Unavailable: no tool/);
});

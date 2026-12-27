import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { UnattendedView, UNSUPPORTED_AUTOSTART } = await import("../src/panels/agents/UnattendedSection.tsx");

const render = (autostart: { enabled: boolean; supported: boolean }) =>
  renderToStaticMarkup(createElement(UnattendedView, { autostart, busy: false, error: null, onSet: () => {} }));

test("the agent page shows whether the daemon starts at login", () => {
  const on = render({ enabled: true, supported: true });
  assert.match(on, /Start the daemon at login/);
  assert.match(on, /awake/);
  assert.doesNotMatch(on, /disabled=""/);
});

test("where no login entry can be made the switch is disabled and says why", () => {
  const off = render({ enabled: false, supported: false });
  assert.match(off, /disabled=""/);
  assert.ok(off.includes(UNSUPPORTED_AUTOSTART.slice(0, 40)));
});

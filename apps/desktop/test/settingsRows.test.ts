// The compact Settings row: where its control stands, what a changed row says, and the description
// that a screen reader always gets whole. Sizes are measured in e2e/settings-density.spec.ts.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { register } from "node:module";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
register(
  `data:text/javascript,${encodeURIComponent(`export async function resolve(specifier, context, next) {
    if (specifier === "./Tooltip.tsx" && context.parentURL?.endsWith("/SettingsRow.tsx")) return next(${JSON.stringify(new URL("./tooltipStub.mjs", import.meta.url).href)}, context);
    try { return await next(specifier, context); } catch (error) {
      if (!specifier.startsWith(".")) throw error;
      for (const end of [".ts", ".tsx", "/index.ts"]) { try { return await next(specifier + end, context); } catch {} }
      throw error;
    }
  }`)}`,
);
const { Row, describedBy } = await import("../src/components/SettingsRow.tsx");
const { FieldRow } = await import("../src/settings/FieldRow.tsx");
const { PersonalityRow } = await import("../src/settings/PersonalityRow.tsx");
const { WorkspacesRootRow } = await import("../src/settings/WorkspacesRootRow.tsx");
const { FIELDS } = await import("../src/settings/fields.ts");
const { DEFAULT_SETTINGS } = await import("../src/settings/settings.ts");

const field = (key: string) => FIELDS.find((each) => each.key === key)!;
const row = (key: string, value: unknown) => renderToStaticMarkup(createElement(FieldRow, { field: field(key), value: value as never, onChange: () => {} }));

test("a row's control stands on the label's line unless it needs the width", () => {
  assert.match(row("restoreSession", true), /class="settings-row inline described"/);
  assert.match(row("uiScale", 1), /class="settings-row below described"/);
  assert.match(row("accent", "white"), /class="settings-row below described"/);
  assert.match(renderToStaticMarkup(createElement(Row, { label: "Plain" })), /class="settings-row inline"/);
});

test("a badge beside a row's name is not part of the name's element", () => {
  const html = renderToStaticMarkup(createElement(Row, { label: "Phone listener", badge: createElement("span", null, "Needs restart") }));
  assert.match(html, /<span>Phone listener<\/span> <span>Needs restart<\/span>/);
});

test("an unchanged row keeps its default in the control's tooltip; a changed one shows it beside Reset", () => {
  const unchanged = row("autoScroll", DEFAULT_SETTINGS.autoScroll);
  assert.match(unchanged, /data-tooltip="Default: On"><div class="settings-row-control">/);
  assert.doesNotMatch(unchanged, /settings-default|reset-link/);
  const changed = row("autoScroll", false);
  assert.match(changed, /<span class="settings-default">Default: On<\/span>/);
  assert.match(changed, /reset-link/);
  assert.doesNotMatch(changed, /data-tooltip=|title="Default/);
});

test("the description has an id, added once to what a control is already described by", () => {
  assert.match(renderToStaticMarkup(createElement(Row, { label: "L", description: "Words" })), /<span id="[^"]+" class="settings-row-description">Words<\/span>/);
  assert.equal(describedBy(null, "d"), "d");
  assert.equal(describedBy("why", "d"), "why d");
  assert.equal(describedBy("why d", "d"), "why d");
});

test("the personality and working folder rows keep their default in the tooltip until it is changed", () => {
  const client = { daemon: undefined, call: () => new Promise(() => {}), onNotification: () => () => {} };
  const entry = (key: string, source: "default" | "user") => ({ key, section: key.split(".")[0], label: "Row", description: "Words", kind: "string", value: "other", default: "plain", source, restart: false });
  const rows = [
    (source: "default" | "user") => createElement(PersonalityRow, { entry: entry("policy.personality", source) as never, engine: "os", client: client as never, onSet: () => {} }),
    (source: "default" | "user") => createElement(WorkspacesRootRow, { entry: entry("workspaces.root", source) as never, client: client as never, onSet: async () => {} }),
  ];
  for (const render of rows) {
    const unchanged = renderToStaticMarkup(render("default"));
    assert.match(unchanged, /data-tooltip="Default: plain"><div class="settings-row-control">/);
    assert.doesNotMatch(unchanged, /settings-default|reset-link/);
    const changed = renderToStaticMarkup(render("user"));
    assert.match(changed, /<span class="settings-default">Default: plain<\/span>/);
    assert.match(changed, /reset-link/);
    assert.doesNotMatch(changed, /data-tooltip=|title="Default/);
  }
});

test("a tooltip with no text shows nothing and closes no other one", () => {
  const tooltip = readFileSync(new URL("../../../packages/ui/src/components/Tooltip.tsx", import.meta.url), "utf8");
  assert.match(tooltip, /const open = wanted && text !== undefined && text !== null && text !== false && text !== "";/);
});

test("a row's label is an element of its own, so its badges are no part of its name", () => {
  const html = renderToStaticMarkup(createElement(Row, { label: "Phone listener", description: "Words", badge: createElement("span", null, "Needs restart") }));
  assert.match(html, /<span class="settings-row-label"><span>Phone listener<\/span> <span>Needs restart<\/span><\/span>/);
});

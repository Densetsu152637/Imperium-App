// Builds the one HTML file of `view`: the markup shell, the inlined style and code, and the plan as inert JSON.
// The plan's text is untrusted. It reaches the page only as escaped text or as JSON that cannot close its element, and the
// Content-Security-Policy allows exactly the inlined code and style by hash, and no network access at all.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { attempt } from '../result.mjs';

const HERE = new URL('./', import.meta.url);
/** The page's modules in dependency order; they share one scope once inlined, so their top-level names are distinct. */
export const CLIENT_MODULES = ['../reach.mjs', 'client/filters.mjs', 'client/relations.mjs', 'client/layout.mjs', 'client/dom.mjs', 'client/overview.mjs', 'client/list.mjs', 'client/panel.mjs', 'client/drawing.mjs', 'client/app.mjs'];

const readText = (name) => fs.readFileSync(new URL(name, HERE), 'utf8').replace(/\r\n/g, '\n');
const sha256 = (text) => `'sha256-${createHash('sha256').update(text).digest('base64')}'`;

/** Escape text for HTML content and quoted attributes. */
export const escapeHtml = (s) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

/** JSON that is safe inside a script element: no character that could close it, open a comment or end a line in JS. */
export const embedJson = (value) => JSON.stringify(value).replace(/[<>&\u2028\u2029]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`);

/** The page's code: the modules without their import and export keywords, in one strict function scope. */
export function clientScript() {
  const body = CLIENT_MODULES.map((m) => readText(m).replace(/^import .*;\n/gm, '').replace(/^export /gm, '')).join('\n');
  return `(() => {\n'use strict';\n${body}\nstart(document);\n})();\n`;
}

/** The complete HTML document for a model from buildModel, as a Result. The same model gives the same bytes. */
export const viewPage = (model) => attempt(() => {
  const script = clientScript();
  const style = readText('style.css');
  const csp = `default-src 'none'; script-src ${sha256(script)}; style-src ${sha256(style)}; base-uri 'none'; form-action 'none'`;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${csp}">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer">
<meta name="color-scheme" content="light dark">
<title>${escapeHtml(model.title)}</title>
<style>${style}</style>
</head>
<body>
<div id="app"><noscript>This page needs JavaScript to show the plan. It loads nothing from the network.</noscript></div>
<script type="application/json" id="plan-data">${embedJson(model)}</script>
<script>${script}</script>
</body>
</html>
`;
});

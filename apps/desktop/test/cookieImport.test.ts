// The cookie import dialog (panels/CookieImportDialog.tsx) and its two calls
// (sessions/browserTakeover.ts): the user picks a source, sees what would be imported and where,
// and nothing is imported until confirmed. The view is rendered to markup, without a window, and
// its handlers are called from the element tree.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { cookieSources, importCookies, type CookiePreview, type CookieSources } from "../src/sessions/browserTakeover.ts";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { CookieImportView } = await import("../src/panels/CookieImportDialog.tsx");

type Props = Parameters<typeof CookieImportView>[0];
type Node = { type: unknown; props: { children?: ReactNode; footer?: ReactNode; type?: string; value?: string; disabled?: boolean; onClick?: () => void; onChange?: (event: unknown) => void } };

const listed: CookieSources = {
  target: "shared",
  sources: [
    { id: "0:Default", browser: "Chrome", name: "Work" },
    { id: "4:abc", browser: "Firefox", name: "default-release" },
  ],
};

const preview: CookiePreview = { id: "p1", site: "example.com", source: "4:abc", count: 3, skipped: { expired: 2 }, target: "shared" };

const view = (props: Partial<Props>): Props => ({
  sources: listed,
  source: "4:abc",
  site: "example.com",
  own: false,
  busy: false,
  error: null,
  onSource: () => {},
  onSite: () => {},
  onOwn: () => {},
  onLook: () => {},
  onImport: () => {},
  onClose: () => {},
  ...props,
});

const markup = (props: Partial<Props>) => renderToStaticMarkup(createElement(CookieImportView, view(props)));

/** Every element under `node`, the dialog's footer included. */
const elements = (node: ReactNode): Node[] => {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!isValidElement(node)) return [];
  const one = node as unknown as Node;
  return [one, ...elements(one.props.children), ...elements(one.props.footer)];
};

const importButtons = (props: Partial<Props>) =>
  elements(CookieImportView(view(props))).filter((one) => one.type === "button" && typeof one.props.children === "string" && /^Import/.test(one.props.children));

test("the dialog lists every source browser and profile and the user picks one", () => {
  const html = markup({ source: "" });
  assert.match(html, /Chrome: Work/);
  assert.match(html, /Firefox: default-release/);
  const picked: string[] = [];
  const radios = elements(CookieImportView(view({ onSource: (id) => picked.push(id) }))).filter((one) => one.type === "input" && one.props.type === "radio");
  assert.deepEqual(radios.map((one) => one.props.value), ["0:Default", "4:abc"]);
  radios[0]!.props.onChange!({});
  assert.deepEqual(picked, ["0:Default"]);
});

test("with no source browser found the dialog says so and offers no import", () => {
  const props = { sources: { target: "shared" as const, sources: [] }, source: "" };
  assert.match(markup(props), /No Chrome, Chromium, Edge, Brave or Firefox profile with cookies was found/);
  assert.equal(importButtons(props).length, 0);
});

test("the preview shows site, counts and target, says shared is seen by every session and offers the session's own profile", () => {
  const html = markup({ preview });
  assert.match(html, /<dt>Site<\/dt><dd>example\.com<\/dd>/);
  assert.match(html, /<dt>Cookies to import<\/dt><dd>3<\/dd>/);
  assert.match(html, /<dt>Left out<\/dt><dd>2<\/dd>/);
  assert.match(html, /shared browser profile\. Every session sees what is in it\./);
  assert.match(html, /own profile instead/);
  const own = markup({ preview, own: true });
  assert.match(own, /This session(&#x27;|')s own browser profile\./);
});

test("nothing is imported until confirmed, and confirming sends exactly what was previewed", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const invoke = async (command: string, args: Record<string, unknown>) => {
    sent.push([command, args]);
    return command === "browser_cookie_sources" ? { ...listed, preview } : { site: "example.com", imported: 3, skipped: {}, target: "shared" };
  };
  await cookieSources(invoke, "s1");
  const looked = await cookieSources(invoke, "s1", { site: "example.com", source: "4:abc" });
  let confirmed = 0;
  markup({ preview: looked.preview, onImport: () => confirmed++ });
  assert.equal(confirmed, 0, "drawing the preview imports nothing");
  assert.deepEqual(sent.map(([command]) => command), ["browser_cookie_sources", "browser_cookie_sources"]);

  const [button] = importButtons({ preview: looked.preview, onImport: () => confirmed++ });
  button!.props.onClick!();
  assert.equal(confirmed, 1);
  await importCookies(invoke, "s1", looked.preview!, true);
  assert.deepEqual(sent[2], ["browser_cookie_import", { session: "s1", confirmed: { preview: "p1", site: "example.com", source: "4:abc", count: 3, own: true } }]);
});

test("sealed cookies are explained before the import: which browser, how many, and signing in by hand", () => {
  const some = markup({ source: "0:Default", preview: { ...preview, source: "0:Default", skipped: { app_bound: 4 } } });
  assert.match(some, /Chrome protects cookies for example\.com/);
  assert.match(some, /4 cookies are left out/);
  assert.match(some, /sign in here by hand/);
});

test("with every cookie sealed there is no import button", () => {
  const sealed = { source: "0:Default", preview: { ...preview, source: "0:Default", count: 0, skipped: { app_bound: 5 } } };
  assert.match(markup(sealed), /Chrome protects cookies/);
  assert.equal(importButtons(sealed).length, 0);
  assert.equal(importButtons({ preview }).length, 1);
});

test("a session with cookies off is told so and offered no import", () => {
  const off = { sources: { ...listed, target: "off" as const }, preview };
  assert.match(markup(off), /Cookies are off for this session/);
  assert.equal(importButtons(off).length, 0);
});

test("while a look or an import runs, the source and the site cannot be changed", () => {
  const inputs = (busy: boolean) => elements(CookieImportView(view({ busy }))).filter((one) => one.type === "input" && (one.props.type === "radio" || one.props.type === "text"));
  assert.deepEqual(inputs(true).map((one) => one.props.disabled), [true, true, true]);
  assert.deepEqual(inputs(false).map((one) => one.props.disabled), [false, false, false]);
});

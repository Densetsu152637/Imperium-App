// The house-model card's rules (src/models/local/princeps.ts) and what it draws
// (PrincepsCard.tsx), rendered to static markup.

import "../../../packages/ui/test/register.mjs";

import { test } from "node:test";
import assert from "node:assert/strict";
import { createElement, isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { canInstall, houseState, installLabel, offered } from "../src/models/local/princeps.ts";

const { PrincepsView } = await import("../src/models/local/PrincepsCard.tsx");

const GIB = 1024 ** 3;
const status = { name: "Fixture", size_bytes: GIB, unmet: [], installed: false, installing: false, error: null, choice_reason: "It fits this computer." };
const houseRow = { id: "princeps", runtime: "cursus", path: "/d/house/princeps/w.safetensors", enabled: true, problem: null } as never;

type Props = Parameters<typeof PrincepsView>[0];
const draw = (over: Partial<Props> = {}) =>
  renderToStaticMarkup(createElement(PrincepsView, { status, error: null, rows: [], defaultModel: null, onInstall: () => {}, onMakeDefault: () => {}, ...over }));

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

test("the card names the size and why this version fits", () => {
  const html = draw();
  assert.match(html, /Fixture/);
  assert.match(html, /1\.0 GiB download\./);
  assert.match(html, /It fits this computer\./);
  assert.match(html, />Download<\/button>/);
});

test("a running download shows downloaded and total size, and no button", () => {
  const running = { ...status, installing: true, done_bytes: GIB / 2 };
  assert.equal(houseState(running), "Downloading: 0.5 of 1.0 GiB.");
  const html = draw({ status: running });
  assert.match(html, /<progress/);
  assert.match(html, /0\.5 of 1\.0 GiB/);
  assert.doesNotMatch(html, /<button/);
});

test("after a failure the card offers Resume", () => {
  const failed = { ...status, error: "broke off" };
  assert.equal(installLabel(failed), "Resume");
  assert.equal(installLabel(status), "Download");
  assert.match(draw({ status: failed }), />Resume<\/button>/);
});

test("once installed it offers Make default and says the profiles use it too", () => {
  const installed = { ...status, installed: true };
  const html = draw({ status: installed, rows: [houseRow] });
  assert.match(html, />Make default<\/button>/);
  assert.doesNotMatch(html, /aria-disabled/);
  assert.match(html, /Emperor and Consul profiles use it too/);
  assert.doesNotMatch(draw(), /Make default/);
  // Already the default: a mark, no button. Not listed yet: the reason, and the button says so.
  assert.doesNotMatch(draw({ status: installed, rows: [houseRow], defaultModel: "cursus:princeps" }), />Make default<\/button>/);
  assert.match(draw({ status: installed }), /aria-disabled="true"[^>]*>Make default/);
  assert.match(draw({ status: installed }), /Rescan the model folders/);
});

test("with nothing offered the card is one line without a dead button", () => {
  const html = draw({ status: null });
  assert.match(html, /still in training; choose another model to start\./);
  assert.doesNotMatch(html, /<button/);
});

test("Dismiss and Suggest again appear only where they are offered", () => {
  assert.match(draw({ onDismiss: () => {} }), /Dismiss the model suggestion/);
  assert.doesNotMatch(draw(), /Dismiss the model suggestion|Suggest again/);
  assert.match(draw({ onSuggestAgain: () => {} }), /Suggest again on new sessions/);
});

test("nothing makes the model the default but the press", () => {
  let pressed = 0;
  // The view keeps no state, so it can be called and its Make default action found.
  const find = (node: ReactNode): (() => void) | null => {
    if (Array.isArray(node)) return node.map(find).find(Boolean) ?? null;
    if (!isValidElement<{ children?: ReactNode; onMake?: () => void }>(node)) return null;
    return node.props.onMake ?? find(node.props.children);
  };
  const tree = PrincepsView({ status: { ...status, installed: true }, error: null, rows: [houseRow], defaultModel: null, onInstall: () => {}, onMakeDefault: () => pressed++ });
  const make = find(tree);
  assert.ok(make);
  assert.equal(pressed, 0);
  make();
  assert.equal(pressed, 1);
});

test("in the Princeps section the card says where cursus-server is and who updates it", () => {
  const here = draw({ runtime: { serverPath: "/data/cursus-server", onServer: false } });
  assert.match(here, /\/data\/cursus-server/);
  assert.match(here, /imperium runtime cursus install/);
  assert.doesNotMatch(here, /owner manages/);
  const server = draw({ runtime: { serverPath: "", onServer: true } });
  assert.match(server, /No custom cursus-server path is set; an installed release is used if there is one/);
  assert.match(server, /on the server, which its owner manages\./);
  assert.doesNotMatch(draw(), /cursus-server/);
});

test("with no custom path the card does not say that no cursus-server is set up", () => {
  const html = draw({ runtime: { serverPath: "", onServer: false } });
  assert.doesNotMatch(html, /No cursus-server is set up/);
  assert.match(html, /an installed release is used if there is one \(<code>imperium runtime cursus status<\/code>\)/);
});

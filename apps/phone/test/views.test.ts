// The phone's views as static markup: what untrusted session content becomes, and what a computer
// that cannot be trusted or reached offers.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, isValidElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { LinkStatus } from "../src/bridge/native.ts";
import { Content, ExternalLink, OpenLink, webLink } from "../src/content.tsx";
import { AgentList, STATE_TEXT, type AgentState } from "../src/views/PersistentAgents.tsx";
import { Approvals } from "../src/views/Approvals.tsx";
import { LinkNotice } from "../src/views/LinkNotice.tsx";
import { Settings } from "../src/views/Settings.tsx";

const markdown = (text: string) => renderToStaticMarkup(createElement(Content, null, text));

test("markdown is drawn and raw HTML is not", () => {
  const html = markdown("**bold** <script>alert(1)</script> <img src=x onerror=alert(1)>\n\n<iframe src='https://example.com'></iframe>");
  assert.match(html, /<strong>bold<\/strong>/);
  assert.doesNotMatch(html, /<(script|img|iframe)/);
});

test("an image is its description, never a request", () => {
  const html = markdown("![a chart](https://example.com/x.png)");
  assert.doesNotMatch(html, /<img|example\.com/);
  assert.match(html, /Image: a chart/);
});

test("only web addresses are links", () => {
  assert.match(markdown("[a](https://example.com/b)"), /<a href="https:\/\/example.com\/b" rel="noreferrer">a<\/a>/);
  for (const target of ["javascript:alert(1)", "file:///etc/passwd", "intent://x", "/settings", "#top"]) {
    assert.doesNotMatch(markdown(`[a](${target})`), /<a /, target);
    assert.equal(webLink(target), null, target);
  }
});

type LinkProps = { onClick: (event: { preventDefault: () => void }) => void };

test("a tapped link goes to the system browser and does not load in the app", () => {
  const opened: string[] = [];
  const links: ReactElement<LinkProps>[] = [];
  // Hooks need a render, so the element is taken from inside one.
  const Probe = () => {
    const drawn = ExternalLink({ href: "https://example.com/", children: "a" });
    if (isValidElement<LinkProps>(drawn)) links.push(drawn);
    return drawn;
  };
  renderToStaticMarkup(createElement(OpenLink, { value: (url: string) => void opened.push(url) }, createElement(Probe)));
  let prevented = false;
  links[0]!.props.onClick({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.ok(prevented);
  assert.deepEqual(opened, ["https://example.com/"]);
});

const notice = (status: LinkStatus) =>
  renderToStaticMarkup(
    createElement(LinkNotice, { view: { id: "a", name: "studio", address: "wss://10.0.0.5:7681/rpc", status }, onRetry: () => undefined, onPairAgain: () => undefined }),
  );
const buttons = (html: string) => [...html.matchAll(/<button[^>]*>([^<]*)</g)].map((match) => match[1]);

test("a changed certificate asks to re-pair and offers nothing else", () => {
  const html = notice("certificate_changed");
  assert.match(html, /certificate changed: re-pair/);
  assert.deepEqual(buttons(html), ["Pair again"]);
});

test("a revoked phone is told it is not paired", () => {
  const html = notice("unpaired");
  assert.match(html, /not paired with studio/);
  assert.deepEqual(buttons(html), ["Pair again"]);
  const settings = renderToStaticMarkup(
    createElement(Settings, {
      computers: [{ id: "a", name: "studio", address: "wss://10.0.0.5:7681/rpc", status: "unpaired" }],
      onPair: async () => undefined,
      onUnpair: async () => undefined,
    }),
  );
  assert.match(settings, /Not paired/);
});

test("without a connection the app does not say that nothing waits", () => {
  const empty = (connected: boolean) =>
    renderToStaticMarkup(createElement(Approvals, { approvals: [], connected, onRespond: async () => undefined, onDismiss: () => undefined }));
  assert.match(empty(true), /Nothing to approve/);
  assert.doesNotMatch(empty(false), /Nothing to approve/);
  assert.match(empty(false), /Not connected/);
});

test("a connected computer has no notice", () => {
  assert.equal(notice("connected"), "");
});

test("the agent list shows each status with its reason, as plain text", () => {
  for (const [status, text] of Object.entries(STATE_TEXT)) {
    const agents = [{ id: "a", environment_id: "e", environment_name: "env", name: "Ada", status: status as AgentState, reason: "<b>why</b>", warning: null, suggestions: [] }];
    const html = renderToStaticMarkup(createElement(AgentList, { agents, approve: true, resume: false, onAct: () => {} }));
    assert.ok(html.includes(text), status);
    assert.match(html, /&lt;b&gt;why&lt;\/b&gt;/);
    assert.doesNotMatch(html, />Resume</);
  }
});

test("a request the phone may not allow has no Allow button", () => {
  const show = (kind: string) =>
    buttons(
      renderToStaticMarkup(
        createElement(Approvals, { approvals: [{ id: 1, kind, summary: "x", requested_at: "2026-01-01T00:00:00Z" }], connected: true, onRespond: async () => undefined, onDismiss: () => undefined }),
      ),
    );
  assert.equal(show("question").length, 1);
  assert.equal(show("schedule").length, 1);
  assert.deepEqual(show("builtin.setup"), []);
  assert.equal(show("push").length, 2);
});

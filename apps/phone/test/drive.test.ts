import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { loadProfiles, ProfileChoice, profileOptions, seenEnvironments, startSession } from "../src/views/Drive.tsx";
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

const listed = {
  enabled: true,
  select: "native",
  packages: [
    { name: "user:consul", source: "user (shipped)" },
    { name: "std:default", source: "std" },
  ],
  profiles: [{ name: "consul", description: "Plans, then works.\nMore.", harness: "ratio:user:consul", origin: "builtin" }],
};

test("the profile choice starts on Native and lists each accepted profile with one line", () => {
  assert.deepEqual(profileOptions(listed as never), [
    { value: "native", label: "Native", description: "Imperium's own agent loop" },
    { value: "consul", label: "Consul", description: "Plans, then works." },
    { value: "std:default", label: "Default", description: "std" },
  ]);
});

test("a new session sends its profile only when it is not Native", async () => {
  const sent: unknown[] = [];
  const created: string[] = [];
  const computer = { call: async (...args: unknown[]) => (sent.push(args), { session_id: "s2" }) };
  await startSession(computer as never, "e", "native", (id) => created.push(id));
  await startSession(computer as never, "e", "consul", (id) => created.push(id));
  assert.deepEqual(sent, [
    ["session.create", { environment_id: "e" }],
    ["session.create", { environment_id: "e", profile: "consul" }],
  ]);
  assert.deepEqual(created, ["s2", "s2"]);
});

test("an older computer, a refused list, Ratio off or nothing accepted leaves no profile choice", async () => {
  const refuses = { call: async () => Promise.reject(new Error("a paired device cannot call harnesses.list")) };
  assert.deepEqual(await loadProfiles(refuses as never), []);
  assert.deepEqual(profileOptions({ ...listed, enabled: false } as never), []);
  assert.deepEqual(profileOptions({ ...listed, packages: [], profiles: [] } as never), []);
  assert.equal(renderToStaticMarkup(createElement(ProfileChoice, { options: [], value: "native", onChange: () => undefined })), "");
});

test("a refused profile is thrown in the computer's words and creates nothing", async () => {
  const words = "permission denied: the profile consul is not accepted from other devices";
  const refuses = { call: async () => Promise.reject(new Error(words)) };
  const created: string[] = [];
  await assert.rejects(startSession(refuses as never, "e", "consul", (id) => created.push(id)), { message: words });
  assert.deepEqual(created, []);
});

test("the profile choice is a labelled combobox that the keyboard reaches", () => {
  const html = renderToStaticMarkup(createElement(ProfileChoice, { options: profileOptions(listed as never), value: "consul", onChange: () => undefined }));
  assert.match(html, /<button[^>]*role="combobox"[^>]*>/);
  assert.match(html, /aria-label="Profile of the new session"/);
  assert.doesNotMatch(html, /tabindex="-1"/);
  assert.match(html, /Plans, then works\./);
});

// The runtime sections (settings/pages/RuntimePages.tsx, settings/runtimesPresent.ts): the three
// sub-headings, and asking again which runtimes are installed after an install or a removal.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mock, test } from "node:test";

import "../../../packages/ui/test/register.mjs";
import { runtimeGroups, runtimesChanged, TUNED_PROFILES, watchRuntimes } from "../src/settings/runtimesPresent.ts";

const { installHouse } = await import("../src/models/local/PrincepsCard.tsx");

const src = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");
const keys = (...names: string[]) => names.map((key) => ({ key }));

test("a runtime's settings are under Loading, Memory and Advanced, and none is left out", () => {
  const entries = keys("runtime.llamacpp.extra_args", "runtime.llamacpp.context", "runtime.llamacpp.backend", TUNED_PROFILES, "runtime.llamacpp.a_new_key");
  const groups = runtimeGroups(entries);
  assert.deepEqual(
    groups.map((group) => [group.heading, group.entries.map((entry) => entry.key)]),
    [
      ["Loading", ["runtime.llamacpp.backend", TUNED_PROFILES]],
      ["Memory", ["runtime.llamacpp.context"]],
      ["Advanced", ["runtime.llamacpp.extra_args", "runtime.llamacpp.a_new_key"]],
    ],
  );
  assert.deepEqual(runtimeGroups(keys("runtime.vllm.extra_args")).map((group) => group.heading), ["Advanced"]);
});

test("installed runtimes are asked for again after an install, an update or a removal", async () => {
  let installed = false;
  let notify: (notification: { method: string; params: unknown }) => void = () => {};
  let off = false;
  const client = {
    call: async (method: string) => {
      if (method === "runtime.status") return { installed: true };
      if (method === "runtime.vllm_status") return { managed: installed ? { present: true } : null };
      throw new Error("Method not found");
    },
    onNotification: (listener: typeof notify) => {
      notify = listener;
      return () => {
        off = true;
      };
    },
  } as unknown as Parameters<typeof watchRuntimes>[0];
  const answers: string[][] = [];
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const stop = watchRuntimes(client, (panes) => answers.push([...panes]));
  await settle();
  assert.deepEqual(answers, [["config:llamacpp"]]);

  installed = true;
  notify({ method: "runtime.vllm_progress", params: { state: "running" } });
  await settle();
  assert.equal(answers.length, 1, "a running job changed nothing yet");
  notify({ method: "runtime.vllm_progress", params: { state: "done" } });
  await settle();
  assert.deepEqual(answers.at(-1), ["config:llamacpp", "config:vllm"]);

  installed = false;
  runtimesChanged();
  await settle();
  assert.deepEqual(answers.at(-1), ["config:llamacpp"]);

  stop();
  assert.ok(off);
  runtimesChanged();
  await settle();
  assert.equal(answers.length, 3);
});

test("a house model download started from a card that is gone still adds the Princeps section", async (t) => {
  mock.timers.enable({ apis: ["setTimeout"] });
  t.after(() => mock.timers.reset());
  let house = { installed: false, installing: false };
  let asks = 0;
  const client = {
    call: async (method: string) => {
      if (method === "models.install_house") return (house = { installed: false, installing: true });
      if (method === "models.house") {
        asks++;
        return house;
      }
      throw new Error("Method not found");
    },
    onNotification: () => () => {},
  } as unknown as Parameters<typeof watchRuntimes>[0];
  const answers: string[][] = [];
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const tick = async () => {
    mock.timers.tick(2000);
    await settle();
    await settle();
  };
  const stop = watchRuntimes(client, (panes) => answers.push([...panes]));
  t.after(stop);
  await settle();
  assert.deepEqual(answers, [[]]);

  await installHouse(client);
  await settle();
  await tick();
  assert.deepEqual(answers.at(-1), [], "still downloading");
  house = { installed: true, installing: false };
  await tick();
  assert.deepEqual(answers.at(-1), ["config:cursus"]);

  const asked = asks;
  await tick();
  assert.equal(asks, asked, "a finished download is not polled any more");
});

test("each runtime section draws its status card above its settings", () => {
  const page = src("settings/pages/RuntimePages.tsx");
  const settings = page.indexOf("runtimeGroups(entries).map");
  for (const card of ["<RuntimeCard", "<VllmCard", "<PrincepsRuntimeCard"]) {
    assert.ok(page.indexOf(card) > 0 && page.indexOf(card) < settings, card);
  }
});

test("a package manager's update of llama.cpp asks first", () => {
  const card = src("models/local/RuntimeCard.tsx");
  assert.match(card, /onClick=\{\(\) => setPending\("external"\)\}/);
  assert.doesNotMatch(card, /onClick=\{startUpdate\}/);
});

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { DISCLOSURE, pollSignIn, startSignIn } from "../src/models/cloudSignIn.ts";

const recorder = () => {
  const calls: [string, unknown][] = [];
  return { calls, caller: { call: <R>(method: string, params?: unknown) => (calls.push([method, params]), Promise.resolve({} as R)) } };
};

test("the desktop shows the CLI's disclosure word for word", () => {
  const source = readFileSync(new URL("../../../crates/imperium-cli/src/cloud.rs", import.meta.url), "utf8");
  const text = /const DISCLOSURE: &str = "\\\r?\n([\s\S]*?)";/.exec(source)?.[1] ?? "";
  const flat = text.replace(/\r?\n {2}/g, " ").split(/\r?\n/).filter((line) => line.startsWith("- ")).map((line) => line.slice(2));
  assert.deepEqual(DISCLOSURE, flat);
});

test("a sign-in sends the accepted disclosure and answers only when asked to", async () => {
  const { calls, caller } = recorder();
  await startSignIn(caller);
  await pollSignIn(caller, "s");
  await pollSignIn(caller, "s", false);
  assert.deepEqual(calls, [
    ["cloud.sign_in_start", { flow: "loopback", accepted_disclosure: true }],
    ["cloud.sign_in_poll", { sign_in_id: "s" }],
    ["cloud.sign_in_poll", { sign_in_id: "s", confirm: false }],
  ]);
});

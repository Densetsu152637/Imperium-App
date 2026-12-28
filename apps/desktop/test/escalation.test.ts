// The Consul escalation toggle (src/settings/escalation.ts): asks first, then writes the user's
// own settings.
import assert from "node:assert/strict";
import { test } from "node:test";

import { ESCALATION_QUESTION, setEscalation } from "../src/settings/escalation.ts";
import { userOnlySetting } from "../src/settings/userOnlySettings.ts";

const recorder = (answer: boolean) => {
  const asked: string[] = [];
  const written: [string, unknown][] = [];
  return {
    asked,
    written,
    confirm: async (question: typeof ESCALATION_QUESTION) => {
      asked.push(question.body);
      return answer;
    },
    write: async (key: string, value: unknown) => {
      written.push([key, value]);
    },
  };
};

test("turning it on asks what it may spend and do, then writes user-only settings", async () => {
  const seen = recorder(true);
  assert.equal(await setEscalation(true, seen.confirm, seen.write), true);
  assert.match(seen.asked[0]!, /spends more/);
  assert.match(seen.asked[0]!, /read, edit and run/);
  assert.deepEqual(seen.written.at(-1), ["escalation.profile", "consul"]);
  assert.ok(seen.written.every(([key]) => userOnlySetting(key)));
});

test("a no writes nothing, and off unsets the profile without a question", async () => {
  const no = recorder(false);
  assert.equal(await setEscalation(true, no.confirm, no.write), false);
  assert.deepEqual(no.written, []);
  const off = recorder(false);
  await setEscalation(false, off.confirm, off.write);
  assert.deepEqual(off.asked, []);
  assert.deepEqual(off.written, [["escalation.profile", null]]);
});

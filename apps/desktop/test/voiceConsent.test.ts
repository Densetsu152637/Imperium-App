// The consent card's flow (src/sessions/voiceConsent.ts) with a fake daemon. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { VOICE_CONSENT_REQUIRED, consentText, sendWithConsent, type ConsentChoice } from "../src/sessions/voiceConsent.ts";

function daemon(choice: ConsentChoice, visible = true) {
  const calls: string[] = [];
  let allowed = false;
  const run = sendWithConsent({
    kind: "audio",
    visible,
    send: async () => {
      calls.push("send");
      if (!allowed) throw Object.assign(new Error("needs consent"), { code: VOICE_CONSENT_REQUIRED });
      return "words";
    },
    target: async () => ({ target: "hosted", endpoint: "cloud", host: "https://speech.example.com:443", consented: false }),
    choose: async (ask) => {
      calls.push(`card ${consentText(ask)}`);
      return choice;
    },
    grant: async (params) => {
      calls.push(`grant ${params.endpoint} ${params.origin} ${params.mode}`);
      allowed = true;
    },
  });
  return { calls, run };
}

test("a refusal shows the card, records the choice and sends again", async () => {
  for (const choice of ["once", "always"] as const) {
    const { calls, run } = daemon(choice);
    assert.equal(await run, "words");
    assert.match(calls[1]!, /card Send your recorded audio to https:\/\/speech\.example\.com:443/);
    assert.equal(calls[2], `grant cloud https://speech.example.com:443 ${choice}`);
  }
});

test("cancel sends nothing more, and a hidden window never asks", async () => {
  const cancelled = daemon(null);
  assert.equal(await cancelled.run, null);
  assert.equal(cancelled.calls.length, 2);
  const hidden = daemon("always", false);
  await assert.rejects(hidden.run, /needs consent/);
  assert.deepEqual(hidden.calls, ["send"]);
});

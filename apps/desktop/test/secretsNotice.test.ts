import assert from "node:assert/strict";
import { test } from "node:test";

import { secretsNotice } from "../src/shared/secretsNotice.ts";

type Status = Parameters<typeof secretsNotice>[0];
const connected = (daemon: object) => ({ kind: "connected", client: { daemon } }) as unknown as Status;

test("the daemon's fallback warning is shown", () => {
  assert.equal(secretsNotice(connected({ secrets_fallback: "kept in a file" })), "kept in a file");
});

test("nothing is shown with a keychain, an older daemon or no connection", () => {
  assert.equal(secretsNotice(connected({})), null);
  assert.equal(secretsNotice({ kind: "connecting" } as unknown as Status), null);
});

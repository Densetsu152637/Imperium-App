// The daemon drops what a client's declared version cannot read, so this package must declare the
// protocol crate's version.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { PROTOCOL_VERSION } from "../src/client.ts";

test("the client declares the protocol crate's version", () => {
  const source = readFileSync(new URL("../../../crates/imperium-protocol/src/lib.rs", import.meta.url), "utf8");
  const found = /pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion \{\s*major: (\d+),\s*minor: (\d+),/.exec(source);
  assert.ok(found, "PROTOCOL_VERSION in imperium-protocol");
  assert.deepEqual({ ...PROTOCOL_VERSION }, { major: Number(found[1]), minor: Number(found[2]) });
});

// Who signed a bundle (src/sessions/signer.ts).

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { fingerprint, pinnedName, SIGNATURE_WARNING } from "../src/sessions/signer.ts";

// The few matchers these tests use, on node:assert.
const contains = (got: unknown, part: unknown) => (got as string).includes(part as string);
const matches = (got: unknown, want: unknown): boolean =>
  Object.entries(want as object).every(([key, value]) => {
    try {
      assert.deepStrictEqual((got as Record<string, unknown>)[key], value);
      return true;
    } catch {
      return false;
    }
  });
const expect = (got: unknown) => ({
  toBe: (want: unknown) => assert.strictEqual(got, want),
  toBeNull: () => assert.strictEqual(got, null),
  toEqual: (want: unknown) => assert.deepStrictEqual(got, want),
  toHaveLength: (length: number) => assert.strictEqual((got as unknown[]).length, length),
  toMatchObject: (want: unknown) => assert.ok(matches(got, want), JSON.stringify(got)),
  toContain: (part: unknown) => assert.ok(contains(got, part), String(got)),
  not: { toContain: (part: unknown) => assert.ok(!contains(got, part), String(got)) },
});

describe("bundle signers", () => {
  it("says a signature identifies the producer and does not make content safe", () => {
    expect(SIGNATURE_WARNING).toBe("a signature identifies who produced this; it does not make the content safe");
  });

  it("names a key by the SHA-256 of its bytes, and only a pinned key by name", async () => {
    const of = await fingerprint("00".repeat(32));
    expect(of).toBe("66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925");
    const pins = { pins: [{ fingerprint: of, name: "Ada" }] };
    expect(pinnedName(pins, of)).toBe("Ada");
    expect(pinnedName(pins, await fingerprint("11".repeat(32)))).toBeNull();
  });
});

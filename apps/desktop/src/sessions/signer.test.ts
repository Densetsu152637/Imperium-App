import { describe, expect, it } from "vitest";

import { fingerprint, pinnedName, SIGNATURE_WARNING } from "./signer";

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

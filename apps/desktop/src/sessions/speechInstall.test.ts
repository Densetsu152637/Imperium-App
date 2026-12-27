import { describe, expect, it } from "vitest";

import { VOICE_NEEDS_INSTALL, installSize, needsInstall } from "./speechInstall";

describe("needsInstall", () => {
  it("reads the daemon's needs-install error", () => {
    const data = { name: "whisper-base", source: "https://example", bytes: 2_000_000, model: "whisper-base" };
    expect(needsInstall({ code: VOICE_NEEDS_INSTALL, data })).toEqual(data);
  });

  it("ignores other errors", () => {
    expect(needsInstall(new Error("no"))).toBeNull();
    expect(needsInstall({ code: -32602, data: { name: "x", source: "y" } })).toBeNull();
  });

  it("says when the size is not known", () => {
    expect(installSize(null)).toBe("unknown size");
    expect(installSize(1_500_000)).toBe("2 MB");
  });
});

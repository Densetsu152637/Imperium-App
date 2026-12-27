// Sharing a session (src/sessions/sharing.ts, SharingLists.tsx).

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { RedactionSpan } from "@imperium/protocol";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { BINARY_WARNING, bundleParams, checkpointNumber, isCheckpointLine, canKeep, fetchBundle, findings, NO_CHOICES, NO_GUARANTEE, toggle } = await import("../src/sessions/sharing.ts");
const { BinaryList, SpanList } = await import("../src/sessions/SharingLists.tsx");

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

const span = (id: string, strength: RedactionSpan["strength"]): RedactionSpan => ({
  id,
  strength,
  class: "secret" as RedactionSpan["class"],
  place: "event 1",
  what: "a token",
  before: "",
  after: "",
});

describe("sharing a session", () => {
  it("gives a certain finding no keep control", () => {
    expect(canKeep(span("a", "certain"))).toBe(false);
    expect(canKeep(span("b", "heuristic"))).toBe(true);
    // An older daemon names no finding: none can be kept, and none hides another.
    expect(canKeep(span("", "heuristic"))).toBe(false);
    expect(findings([span("", "certain"), span("", "heuristic")])).toHaveLength(2);
  });

  it("lists each finding once", () => {
    expect(findings([span("a", "certain"), span("a", "certain")])).toHaveLength(1);
  });

  it("asks for nothing extra until the user chooses it", () => {
    expect(toggle(toggle([], "b"), "b")).toEqual([]);
    expect(bundleParams("s", NO_CHOICES, true)).toMatchObject({ dry_run: true, keep: [], include_memory: false, include_personal: false, include_binary: [] });
    expect(bundleParams("s", { ...NO_CHOICES, binary: ["a.png"] }, false)).toMatchObject({ dry_run: false, include_binary: ["a.png"] });
    expect(bundleParams("s", NO_CHOICES, false, true)).toMatchObject({ sign: true });
    expect(NO_GUARANTEE).toContain("does not mean");
  });

  it("draws no keep control for a certain span, and its text as plain text", () => {
    const hostile = { ...span("a", "certain"), before: "<img src=x>", place: "**/etc/<b>" };
    const html = renderToStaticMarkup(createElement(SpanList, { spans: [hostile], keep: [], busy: false, onKeep: () => {} }));
    expect(html).not.toContain("checkbox");
    expect(html).not.toContain("<img");
    expect(html).not.toContain("<b>");
    expect(html).toContain("&lt;img");
  });

  it("leaves a binary file unticked and warns once it is ticked", () => {
    const artefacts = [{ name: "<i>.png", binary: true, included: false }];
    const draw = (chosen: string[]) => renderToStaticMarkup(createElement(BinaryList, { artefacts, chosen, busy: false, onChoose: () => {} }));
    expect(draw([])).not.toContain('checked=""');
    expect(draw([])).not.toContain(BINARY_WARNING);
    expect(draw(["<i>.png"])).toContain(BINARY_WARNING);
    expect(draw([])).not.toContain("<i>");
  });

  it("fetches a server's bundle in pieces, saves it, then removes it", async () => {
    const calls: string[] = [];
    const call = async <Result,>(method: string, params: unknown) => {
      calls.push(method);
      const { offset } = params as { offset?: number };
      return { data: btoa(offset === 0 ? "ab" : "c"), size: 3 } as Result;
    };
    let got: number[] = [];
    const saved = await fetchBundle(call, { name: "s.imperium-session", path: "/x", size: 3, sha256: "" }, async (bytes) => {
      got = [...bytes];
      return true;
    });
    expect(saved).toBe(true);
    expect(got).toEqual([97, 98, 99]);
    expect(calls).toEqual(["session.bundle_read", "session.bundle_read", "session.bundle_remove"]);
  });
});

describe("checkpoints", () => {
  it("are left out unless asked for, and opt-ins go only with them", () => {
    expect(bundleParams("s", { ...NO_CHOICES, binaryCheckpoints: [2] }, true)).toMatchObject({ include_checkpoints: false, checkpoints: [] });
    expect(bundleParams("s", { ...NO_CHOICES, checkpoints: true, binaryCheckpoints: [2] }, true)).toMatchObject({ include_checkpoints: true, checkpoints: [2] });
  });

  it("are told from artefacts, and only a checkpoint's own line has a number", () => {
    expect(isCheckpointLine({ name: "checkpoints/3-0/a.txt" })).toBe(true);
    expect(isCheckpointLine({ name: "checkpoints.png" })).toBe(false);
    expect(checkpointNumber("checkpoints/3-0")).toBe(3);
    expect(checkpointNumber("checkpoints/3-0/a.txt")).toBeNull();
  });
});

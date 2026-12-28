import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { HarnessEvidenceResult } from "@imperium/protocol";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { HarnessReview } = await import("../src/settings/HarnessReview.tsx");

const evidence = {
  candidate: { id: "c", package: "user:consul", kind: "patch", predicted_effect: "shorter" },
  instructions_changed: true,
  behavior_diff: ["changed"],
  source_diff: "<b>not markup</b>",
  digest: "d",
  blocked: [],
} as unknown as HarnessEvidenceResult;

const render = (shown: HarnessEvidenceResult) => renderToStaticMarkup(createElement(HarnessReview, { evidence: shown, onPromote: () => {} }));
const promote = (markup: string) => markup.match(/<button[^>]*>(?:(?!<\/button>).)*Promote(?:(?!<\/button>).)*<\/button>/)?.[0] ?? "";

test("behavior is shown, then source as text, then evidence", () => {
  const markup = render(evidence);
  const source = markup.indexOf("&lt;b&gt;not markup&lt;/b&gt;");
  assert.ok(markup.indexOf("Instruction text") < source);
  assert.ok(source < markup.indexOf("Predicted"));
});

test("a blocked candidate is not offered", () => {
  assert.match(promote(render({ ...evidence, blocked: ["canary failed"] })), /disabled=""/);
});

test("a thought shows the diff and the evidence record with model text left inert", () => {
  const markup = render({
    ...evidence,
    candidate: { ...evidence.candidate, kind: "thought" },
    behavior_diff: ['tune TONE: "brief" -> "[link](http://x) <img src=x>"'],
    baseline: { passed: 5, cases: 10, low_permille: 200, high_permille: 800 },
    result: { passed: 7, cases: 10, low_permille: 400, high_permille: 900 },
    canary_passed: true,
  } as HarnessEvidenceResult);
  for (const part of ["(thought)", "[link](http://x) &lt;img src=x&gt;", "5/10 passed", "7/10 passed", "Canary: passed"]) assert.ok(markup.includes(part), part);
  assert.doesNotMatch(markup, /<(a|img)[\s>/]/);
});

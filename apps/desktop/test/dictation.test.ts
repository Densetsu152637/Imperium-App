import assert from "node:assert/strict";
import { test } from "node:test";
import { languageOptions, languageRefusal } from "../src/sessions/dictation.ts";

const status = { language: "de", model: "ggml-base.en.bin", english_only: true, partials: false };

test("another language on an English-only model is refused, naming a multilingual one", () => {
  assert.match(languageRefusal(status) ?? "", /ggml-base\.bin/);
});

test("auto, English, a multilingual model or an unknown status record", () => {
  for (const language of ["auto", "en", "en-GB"]) assert.equal(languageRefusal({ ...status, language }), null);
  assert.equal(languageRefusal({ ...status, english_only: false }), null);
  assert.equal(languageRefusal(null), null);
});

test("a tag set elsewhere is listed once", () => {
  assert.ok(languageOptions("sv").some(([tag]) => tag === "sv"));
  assert.equal(languageOptions("de").filter(([tag]) => tag === "de").length, 1);
});

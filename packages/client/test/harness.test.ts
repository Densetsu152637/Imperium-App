import assert from "node:assert/strict";
import { test } from "node:test";

import { applyLabelled, authoredPackages, describeHarnessApproval, escapeHidden, replayNotes, splitSummary } from "../src/sessions/harness.ts";

test("hidden and control characters are escaped, line breaks and tabs are kept", () => {
  assert.equal(escapeHidden("a\u001b[2Jb\u202Ec\r\n\td"), "a\\u{1b}[2Jb\\u{202e}c\\u{d}\n\td");
});

test("a multi-line summary splits into a headline and the whole rest", () => {
  assert.deepEqual(splitSummary("run it\nTools: read\n| let x = [a](b)"), { headline: "run it", body: "Tools: read\n| let x = [a](b)" });
  assert.deepEqual(splitSummary("cargo test"), { headline: "cargo test" });
});

test("an approval says what was decided and with what authority", () => {
  const text = describeHarnessApproval({
    name: "tidy",
    version: 2,
    decision: "denied",
    authority: { tools: ["read_file"], mode: "ask", folders: [], tokens: null, cost_usd: null },
  });
  assert.equal(text, "Harness tidy v2 denied (tools: read_file; mode: ask; folders: none; budget: no cap of its own)");
});

test("authored packages are listed once, at their newest version", () => {
  const entries = [
    { kind: "harness", name: "b", version: 1 },
    { kind: "user" },
    { kind: "harness", name: "a", version: 1 },
    { kind: "harness", name: "b", version: 2 },
  ];
  assert.deepEqual(authoredPackages(entries), [{ name: "a", version: 1 }, { name: "b", version: 2 }]);
  assert.deepEqual(authoredPackages([{ kind: "user" }]), []);
});

test("a labelled main conversation is remembered with where to fork, until declassified", () => {
  const entries = [{ kind: "user", event: 3 }, { kind: "tool", event: 4 }];
  const labelled = applyLabelled(null, { type: "conversation_labelled", conversation: 1 }, entries);
  assert.deepEqual(labelled, { before: 3 });
  assert.equal(applyLabelled(labelled, { type: "conversation_labelled", conversation: 1 }, []), labelled);
  assert.equal(applyLabelled(null, { type: "conversation_labelled", conversation: 7 }, entries), null);
  assert.equal(applyLabelled(labelled, { type: "conversation_declassified" }, entries), null);
});

test("a replay says whether it diverged and how much was redacted", () => {
  const notes = replayNotes({ ok: false, diverged: ["model", "2"], redacted: 3, error: null, events_omitted: 0 });
  assert.deepEqual(notes, ["The turn did not replay as recorded.", "Diverged at model / 2.", "Redacted bodies: 3."]);
});

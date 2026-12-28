// The permissions page's rule strings, repository trust states and one-retry approvals.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  approvalLabel,
  canApprove,
  invalidReason,
  listsOfRules,
  parseLines,
  refusals,
  repositoryRows,
  rulesOfLists,
} from "../src/settings/permissions/scopedRules.ts";
import { readSplit } from "./splitSource.ts";

test("Claude Code rule strings pass, invalid ones are refused with the reason", () => {
  for (const line of ["Bash(cargo test *)", "Read(./.env)", "Bash", "*", "mcp__github__*"]) {
    assert.equal(invalidReason(line, "user"), null, line);
  }
  assert.match(invalidReason("Bash(rm *", "user") ?? "", /closing parenthesis/);
  assert.match(invalidReason("Bash rm)", "user") ?? "", /not a tool name/);
  assert.match(invalidReason("(rm *)", "user") ?? "", /tool name/);
  assert.match(refusals({ allow: [], ask: [], deny: ["x)"] }, "user")[0] ?? "", /^deny "x\)":/);
});

test("an environment refuses Claude Code's tool names, which would match nothing there", () => {
  assert.match(invalidReason("Bash(rm *)", "environment") ?? "", /run_command/);
  assert.equal(invalidReason("run_command(rm *)", "environment"), null);
});

test("environment rules read and write as strings, deny last", () => {
  const lists = { allow: ["run_command(cargo test)"], ask: ["web_fetch"], deny: ["read_file(.env)"] };
  const rules = rulesOfLists(lists);
  assert.deepEqual(
    rules.map((rule) => rule.action),
    ["allow", "ask", "deny"],
  );
  assert.deepEqual(listsOfRules(rules), lists);
  assert.deepEqual(parseLines(" a \n\n b\r\n"), ["a", "b"]);
});

test("a repository's rules say whether they apply", () => {
  const rows = repositoryRows({ scope: "repository", allow: [], ask: ["Bash"], deny: [], held: ["Bash(x)"], needs_review: [] });
  assert.deepEqual(
    rows.map((row) => row.state),
    ["Not trusted: does nothing", "Applies"],
  );
});

test("a blocked call is approved at most once", () => {
  const block = { id: "b1" };
  assert.equal(canApprove({}, block), true);
  for (const approval of ["sending", "approved", "gone"] as const) {
    assert.equal(canApprove({ b1: approval }, block), false);
  }
  assert.equal(approvalLabel(undefined), "Approve once");
});

test("the page saves through the user's connection and lists what needs review", () => {
  const section = readSplit("settings/permissions/ScopedRulesSection.tsx");
  assert.match(section, /wideningCaller\(saveOn \?\? client\)[\s\S]*"permissions\.scoped_set"/);
  assert.match(section, /need your review/);
  assert.match(readSplit("settings/permissions/RecentlyBlocked.tsx"), /wideningCaller\(saveOn \?\? client\)[\s\S]*"permissions\.approve_block"/);
});

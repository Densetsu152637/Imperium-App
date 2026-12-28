// The Connectors window's search and name rules (connectors/common.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  clientSecretPlaceholder, count, isHttpUrl, matches, missingAccess, missingSecretIndex, nameProblem, NAME_PATTERN,
  oauthFields, oauthProblem, oauthSettings, urlProblem,
} from "../src/connectors/common.ts";

test("a search matches when every word appears in any of the texts, ignoring case", () => {
  assert.ok(matches("git hub", "GitHub", null, undefined));
  assert.ok(matches("", "anything"));
  assert.ok(!matches("git lab", "GitHub"));
  assert.ok(matches("code review", "Code", "review tools"));
});

test("a count reads as a phrase, or nothing when zero", () => {
  assert.equal(count(0, "skill"), null);
  assert.equal(count(1, "skill"), "1 skill");
  assert.equal(count(3, "hook"), "3 hooks");
});

test("server names are lowercase letters, digits, underscore and hyphen, up to forty", () => {
  assert.ok(NAME_PATTERN.test("github"));
  assert.ok(NAME_PATTERN.test("my_server-2"));
  assert.ok(!NAME_PATTERN.test("My Server"));
  assert.ok(!NAME_PATTERN.test("-lead"));
  assert.ok(!NAME_PATTERN.test("a".repeat(41)));
});

test("only absolute http and https addresses pass the URL check", () => {
  assert.ok(isHttpUrl("https://example.com/mcp"));
  assert.ok(isHttpUrl(" http://localhost:8080 "));
  assert.ok(!isHttpUrl("example.com/mcp"));
  assert.ok(!isHttpUrl("ftp://example.com"));
  assert.ok(!isHttpUrl("javascript:alert(1)"));
  assert.ok(!isHttpUrl("http//broken"));
});

test("a URL field is required only when it must be, and malformed text is always a problem", () => {
  assert.match(urlProblem("", true) ?? "", /URL/);
  assert.equal(urlProblem("  ", false), null);
  assert.match(urlProblem("not a url", false) ?? "", /http/);
  assert.equal(urlProblem("https://example.com", true), null);
});

test("a name problem is the pattern, then a clash with an existing connector for new ones only", () => {
  const taken = new Set(["github"]);
  assert.match(nameProblem("Bad Name", taken, false) ?? "", /lowercase/);
  assert.match(nameProblem("github", taken, false) ?? "", /already exists/);
  assert.equal(nameProblem("github", taken, true), null);
  assert.equal(nameProblem("slack", taken, false), null);
});

test("the missing secret is the first named row with no typed and no saved value", () => {
  const row = (key: string, value: string, existing: string | null) => ({ key, value, existing });
  assert.equal(missingSecretIndex([]), -1);
  assert.equal(missingSecretIndex([row("A", "x", null), row("B", "", "saved"), row("", "", null)]), -1);
  assert.equal(missingSecretIndex([row("A", "x", null), row(" B ", "", null), row("C", "", null)]), 1);
});

test("the sign-in client fields save and reload, and the secret shows only as set or not set", () => {
  const saved = oauthSettings({ clientId: " app-1 ", clientSecret: "hunter2", callbackPort: "8123" });
  assert.deepEqual(saved, { client_id: "app-1", client_secret_set: false, callback_port: 8123, client_secret: "hunter2" });
  const answered = { client_id: "app-1", client_secret_set: true, callback_port: 8123 };
  assert.deepEqual(oauthFields(answered), { clientId: "app-1", clientSecret: "", callbackPort: "8123" });
  assert.deepEqual(oauthSettings(oauthFields(answered)), { client_id: "app-1", client_secret_set: false, callback_port: 8123 });
  assert.equal(clientSecretPlaceholder(answered), "Set · type to replace");
  assert.equal(clientSecretPlaceholder(undefined), "Not set");
  assert.equal(oauthSettings(oauthFields(undefined)), undefined);
});

test("a callback port must be a port, and a secret or port needs a client ID", () => {
  assert.equal(oauthProblem({ clientId: "", clientSecret: "", callbackPort: "" }), null);
  assert.equal(oauthProblem({ clientId: "a", clientSecret: "", callbackPort: "65535" }), null);
  assert.ok(oauthProblem({ clientId: "a", clientSecret: "", callbackPort: "0" }));
  assert.ok(oauthProblem({ clientId: "a", clientSecret: "", callbackPort: "70000" }));
  assert.ok(oauthProblem({ clientId: "", clientSecret: "s", callbackPort: "" }));
});

test("only a signed-in server that refused a call reads as needing more access", () => {
  const status = { state: "connected" as const, tools: [], error: null, checked_at: null, missing_secrets: [], sign_in: "signed_in" as const };
  assert.equal(missingAccess(status), null);
  assert.match(missingAccess({ ...status, needs_scope: "repo" }) ?? "", /lacks repo/);
  assert.ok(missingAccess({ ...status, needs_scope: "" }));
  assert.equal(missingAccess({ ...status, state: "disabled", needs_scope: "repo" }), null);
});

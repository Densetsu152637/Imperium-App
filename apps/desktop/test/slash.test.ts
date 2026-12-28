// `/` in the composer (src/sessions/slash.ts): completing built-in commands and the session's skills
// (`session.skills`), and invoking a skill as an ordinary message. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { SessionSkill } from "@imperium/protocol";

import { activeSlash, insertSlash, parseAddFolder, parseSlash, skillInvocation, slashOptions } from "../src/sessions/slash.ts";

const skills: SessionSkill[] = [
  { name: "doctrine:debugging", description: "Investigate a failure", origin: "plugin:doctrine" },
  { name: "deploy", description: "Deploy the site", argument_hint: "[environment]", origin: "user" },
  // A project skill a built-in's name hides.
  { name: "init", description: "The project's own init", origin: "project" },
];

test("a / that starts the message completes while the caret is in the name", () => {
  assert.equal(activeSlash("/", 1), "");
  assert.equal(activeSlash("/deb", 4), "deb");
  assert.equal(activeSlash("/deploy staging", 15), null, "the arguments are being typed");
  assert.equal(activeSlash("please /deploy", 14), null);
  assert.equal(activeSlash("/deploy", 3), "de", "up to the caret");
});

test("the picker offers built-ins first, then matching skills, by full name or skill name", () => {
  const all = slashOptions("", skills).map((option) => `${option.kind}:${option.name}`);
  assert.deepEqual(all, [
    "builtin:init",
    "builtin:code-review",
    "builtin:security-review",
    "skill:doctrine:debugging",
    "skill:deploy",
  ]);
  assert.deepEqual(
    slashOptions("de", skills).map((option) => option.name),
    ["doctrine:debugging", "deploy"],
  );
  assert.deepEqual(
    slashOptions("doctrine:", skills).map((option) => option.name),
    ["doctrine:debugging"],
  );
  const deploy = slashOptions("dep", skills)[0];
  assert.equal(deploy.argumentHint, "[environment]");
  assert.equal(deploy.kind, "skill");
  // The built-in keeps `/init`; the skill of that name is not offered.
  assert.deepEqual(
    slashOptions("in", skills).map((option) => `${option.kind}:${option.name}`),
    ["builtin:init"],
  );
  assert.deepEqual(slashOptions("zzz", skills), []);
});

test("choosing an option completes the name and keeps what followed it", () => {
  const [debugging] = slashOptions("deb", skills);
  assert.deepEqual(insertSlash("/deb", debugging), { text: "/doctrine:debugging ", caret: 20 });
  assert.deepEqual(insertSlash("/deb the parser fails", debugging), {
    text: "/doctrine:debugging the parser fails",
    caret: 20,
  });
});

test("a skill is invoked as a message; a built-in stays a command", () => {
  assert.equal(skillInvocation("/doctrine:debugging the parser fails", skills)?.name, "doctrine:debugging");
  assert.equal(skillInvocation(" /deploy staging ", skills)?.name, "deploy");
  assert.equal(skillInvocation("/deploy", skills)?.name, "deploy");
  assert.equal(skillInvocation("/deployment", skills), null);
  assert.equal(skillInvocation("please /deploy", skills), null);
  // `/init` is the built-in command, whatever skills there are.
  assert.equal(skillInvocation("/init", skills), null);
  assert.deepEqual(parseSlash("/init"), { command: "init", rest: "" });
  assert.equal(parseSlash("/deploy staging"), null);
});

// Prompts of connected MCP servers, listed by `session.skills` with `kind: "mcp_prompt"`.
const withPrompts: SessionSkill[] = [
  ...skills,
  { name: "mcp__docs__review", description: "Review a file", argument_hint: "<path> [depth]", origin: "mcp:docs", kind: "mcp_prompt" },
  { name: "mcp__docs__summarise", description: "Summarise", origin: "mcp:docs", kind: "mcp_prompt" },
  // A skill of the same name keeps it over the prompt.
  { name: "mcp__docs__deploy", description: "A prompt", origin: "mcp:docs", kind: "mcp_prompt" },
  { name: "mcp__docs__deploy", description: "A skill", origin: "user" },
  // A built-in command keeps its name over a prompt.
  { name: "init", description: "A prompt", origin: "mcp:docs", kind: "mcp_prompt" },
];

test("the picker offers MCP prompts after skills, found by their full name or the prompt's own", () => {
  const all = slashOptions("", withPrompts, 20).map((option) => `${option.kind}:${option.name}`);
  assert.deepEqual(all, [
    "builtin:init",
    "builtin:code-review",
    "builtin:security-review",
    "skill:doctrine:debugging",
    "skill:deploy",
    "skill:mcp__docs__deploy",
    "mcp-prompt:mcp__docs__review",
    "mcp-prompt:mcp__docs__summarise",
  ]);
  const [review] = slashOptions("rev", withPrompts);
  assert.equal(review.name, "mcp__docs__review");
  assert.equal(review.kind, "mcp-prompt");
  assert.equal(review.argumentHint, "<path> [depth]");
  assert.deepEqual(
    slashOptions("mcp__docs__s", withPrompts).map((option) => option.name),
    ["mcp__docs__summarise"],
  );
  assert.deepEqual(insertSlash("/rev", review), { text: "/mcp__docs__review ", caret: 19 });
});

test("an MCP prompt is invoked as a message, a skill or built-in of its name comes first", () => {
  assert.equal(skillInvocation("/mcp__docs__review src/lib.rs", withPrompts)?.kind, "mcp_prompt");
  assert.equal(skillInvocation("/mcp__docs__deploy", withPrompts)?.kind, undefined, "the skill wins");
  assert.equal(skillInvocation("/init", withPrompts), null);
  assert.equal(skillInvocation("/mcp__docs__missing", withPrompts), null);
});

test("/add-dir names a folder and nothing else does", () => {
  assert.equal(parseAddFolder("/add-dir ~/other repo "), "~/other repo");
  for (const text of ["/add-dir", "/add-directory x", "please /add-dir x"]) assert.equal(parseAddFolder(text), null, text);
});

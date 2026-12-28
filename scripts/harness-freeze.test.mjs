import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { check, write } from "./harness-freeze.mjs";

const PROMPTS = "crates/imperium-protocol/schemas/prompts";
const TOOLS = "crates/imperium-protocol/schemas/tools";

function put(root, file, content) {
  mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
  writeFileSync(path.join(root, file), content);
}

function tree(t, eol = "\n") {
  const root = mkdtempSync(path.join(tmpdir(), "harness-freeze-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const files = {
    "harnesses/RATIO_REV": "abc123\n",
    "harnesses/aedile/main.ratio": "aedile\n",
    "harnesses/aedile/variants/honest/main.ratio": "honest\n",
    "harnesses/apparitor/main.ratio": "apparitor\n",
    "harnesses/consul/main.ratio": [
      "const RETRY_TEMPERATURE = 0.4",
      "// sampling: { temperature: 0.9 }",
      "with { sampling: { temperature: 0.0 } }",
      "m.x(b) with { sampling: { temperature: RETRY_TEMPERATURE } }",
      "",
    ].join("\n"),
    "harnesses/emperor/main.ratio": "  sampling: { temperature: 0.0, top_p: 0.95 },\n",
    "harnesses/quaestor/main.ratio": "quaestor\n",
    [`${PROMPTS}/emperor-root.md`]: "You are.\nBe brief.\n",
    [`${TOOLS}/index.json`]: '{"tools": []}\n',
  };
  for (const [file, content] of Object.entries(files)) put(root, file, content.replace(/\n/g, eol));
  return root;
}

const manifest = (root) => readFileSync(path.join(root, "harnesses/FROZEN.md"), "utf8");

test("write lists the pin, each file's digest and the sampling settings", (t) => {
  const root = tree(t);
  write(root);
  const text = manifest(root);
  assert.match(text, /^RATIO_REV: `abc123`$/m);
  for (const file of [
    "harnesses/aedile/main.ratio",
    "harnesses/aedile/variants/honest/main.ratio",
    "harnesses/apparitor/main.ratio",
    "harnesses/consul/main.ratio",
    "harnesses/emperor/main.ratio",
    "harnesses/quaestor/main.ratio",
    `${PROMPTS}/emperor-root.md`,
    `${TOOLS}/index.json`,
  ]) {
    const hash = createHash("sha256").update(readFileSync(path.join(root, file))).digest("hex");
    assert.ok(text.includes(`| \`${file}\` | \`${hash}\` |`), file);
  }
  assert.ok(text.includes("- `harnesses/consul/main.ratio`: `{ temperature: 0.0 }`"));
  assert.ok(text.includes("`{ temperature: RETRY_TEMPERATURE (= 0.4) }`"));
  assert.ok(text.includes("`{ temperature: 0.0, top_p: 0.95 }`"));
  assert.ok(!text.includes("0.9 }"), "a comment states nothing");
  assert.match(text, /### quaestor\n\n- none stated/);
});

test("the same tree gives the same bytes, whatever its line endings", (t) => {
  const root = tree(t);
  write(root);
  const first = manifest(root);
  write(root);
  assert.equal(manifest(root), first);
  const crlf = tree(t, "\r\n");
  write(crlf);
  assert.equal(manifest(crlf), first);
});

test("write refuses a tree that lacks a package", (t) => {
  const root = tree(t);
  rmSync(path.join(root, "harnesses/quaestor"), { recursive: true });
  assert.throws(() => write(root), /harnesses\/quaestor/);
  assert.ok(!existsSync(path.join(root, "harnesses/FROZEN.md")));
});

test("check passes on an unchanged tree", (t) => {
  const root = tree(t);
  write(root);
  assert.equal(check(root).ok, true);
});

test("check names each changed, added and missing file", (t) => {
  const root = tree(t);
  write(root);
  put(root, "harnesses/RATIO_REV", "def456\n");
  put(root, "harnesses/emperor/main.ratio", "other\n");
  put(root, `${PROMPTS}/emperor-root.md`, "You are not.\n");
  put(root, "harnesses/consul/shots.ratio", "new\n");
  put(root, `${TOOLS}/new.json`, "{}\n");
  rmSync(path.join(root, "harnesses/apparitor/main.ratio"));
  assert.deepEqual(check(root), {
    ok: false,
    lines: [
      "changed: harnesses/RATIO_REV",
      `changed: ${PROMPTS}/emperor-root.md`,
      `added: ${TOOLS}/new.json`,
      "missing: harnesses/apparitor/main.ratio",
      "added: harnesses/consul/shots.ratio",
      "changed: harnesses/emperor/main.ratio",
    ],
  });
});

test("check fails on a manifest edited by hand", (t) => {
  const root = tree(t);
  write(root);
  put(root, "harnesses/FROZEN.md", manifest(root).replace("top_p: 0.95", "top_p: 0.5"));
  assert.equal(check(root).ok, false);
});

test("check passes with a clear line when there is no manifest", (t) => {
  const result = check(tree(t));
  assert.equal(result.ok, true);
  assert.match(result.lines.join("\n"), /no harnesses\/FROZEN\.md.*nothing to check/);
});

test("the command line writes, checks and exits non-zero on a difference", (t) => {
  const root = tree(t);
  const script = path.join(root, "scripts/harness-freeze.mjs");
  mkdirSync(path.dirname(script), { recursive: true });
  copyFileSync(fileURLToPath(new URL("./harness-freeze.mjs", import.meta.url)), script);
  const run = (...args) => spawnSync(process.execPath, [script, ...args], { encoding: "utf8" });
  assert.equal(run("--check").status, 0);
  assert.equal(run("--write").status, 0);
  assert.equal(run("--check").status, 0);
  put(root, "harnesses/quaestor/main.ratio", "changed\n");
  const failed = run("--check");
  assert.equal(failed.status, 1);
  assert.match(failed.stderr, /changed: harnesses\/quaestor\/main\.ratio/);
  assert.equal(run().status, 2);
});

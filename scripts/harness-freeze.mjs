#!/usr/bin/env node
// Writes and checks harnesses/FROZEN.md, the manifest of the frozen harnesses: the Ratio pin, the
// SHA-256 (line endings read as LF) of every .ratio file of the five packages and of each system
// prompt and tool list named below, and the sampling settings the packages state.
//
//   node scripts/harness-freeze.mjs --write   makes the manifest
//   node scripts/harness-freeze.mjs --check   fails when the tree differs from it

import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const MANIFEST = "harnesses/FROZEN.md";
const RATIO_REV = "harnesses/RATIO_REV";
const PACKAGES = ["aedile", "apparitor", "consul", "emperor", "quaestor"];
// Whole folders, so a new prompt or tool shows up as added.
const SYSTEM_PROMPTS = { dir: "crates/imperium-protocol/schemas/prompts", suffix: ".md" };
const TOOL_LISTS = { dir: "crates/imperium-protocol/schemas/tools", suffix: ".json" };

// Code-point order: the same bytes on every machine, whatever its locale.
const compare = (a, b) => (a < b ? -1 : a > b ? 1 : 0);

function read(root, file) {
  return readFileSync(path.join(root, file), "utf8").replace(/\r\n/g, "\n");
}

function list(root, dir, suffix, recursive) {
  if (!existsSync(path.join(root, dir))) return [];
  return readdirSync(path.join(root, dir), { withFileTypes: true }).flatMap((entry) => {
    const file = `${dir}/${entry.name}`;
    if (entry.isDirectory()) return recursive ? list(root, file, suffix, recursive) : [];
    return entry.name.endsWith(suffix) ? [file] : [];
  });
}

function digest(root, file) {
  const bytes = readFileSync(path.join(root, file)).toString("latin1").replace(/\r\n/g, "\n");
  return createHash("sha256").update(bytes, "latin1").digest("hex");
}

// Ratio source without its `//` comments; `//` inside a string stays.
function code(source) {
  return source.replace(/("(?:[^"\\\n]|\\.)*")|\/\/[^\n]*/g, (_, string) => string ?? "");
}

// Each distinct `sampling:` setting of a source, with the file's constants written out.
function sampling(source) {
  const text = code(source);
  const constants = new Map(
    [...text.matchAll(/^\s*(?:pub\s+)?const\s+(\w+)[^=\n]*=\s*([^\n]+)$/gm)].map((m) => [m[1], m[2].trim()]),
  );
  const found = [...text.matchAll(/\bsampling\s*:\s*(\{[^{}]*\}|[^,{}\n]+)/g)].map((match) => {
    const setting = match[1].replace(/\s+/g, " ").trim();
    return setting.replace(/\b[A-Z][A-Z0-9_]*\b/g, (name) =>
      constants.has(name) ? `${name} (= ${constants.get(name)})` : name,
    );
  });
  return [...new Set(found)].sort(compare);
}

/** What the tree holds now: the pin, each frozen file's digest and the sampling settings. */
export function snapshot(root) {
  const ratioRev = existsSync(path.join(root, RATIO_REV)) ? read(root, RATIO_REV).trim() : "";
  const packages = PACKAGES.map((name) => ({
    name,
    files: list(root, `harnesses/${name}`, ".ratio", true).sort(compare),
  }));
  const prompts = list(root, SYSTEM_PROMPTS.dir, SYSTEM_PROMPTS.suffix, false).sort(compare);
  const tools = list(root, TOOL_LISTS.dir, TOOL_LISTS.suffix, false).sort(compare);
  const all = [...packages.flatMap((p) => p.files), ...prompts, ...tools];
  return {
    ratioRev,
    packages,
    prompts,
    tools,
    digests: new Map(all.map((file) => [file, digest(root, file)])),
    sampling: packages.map(({ name, files }) => ({
      name,
      settings: files.flatMap((file) => sampling(read(root, file)).map((setting) => ({ file, setting }))),
    })),
  };
}

function render(state) {
  const table = (title, files) => [
    `## ${title}`,
    "",
    "| File | SHA-256 |",
    "|---|---|",
    ...files.map((file) => `| \`${file}\` | \`${state.digests.get(file)}\` |`),
    "",
  ];
  return [
    "# Frozen harnesses",
    "",
    "Written by `node scripts/harness-freeze.mjs --write`; do not edit. Digests read CRLF line endings as LF.",
    "",
    `RATIO_REV: \`${state.ratioRev}\``,
    "",
    ...table("Harness packages", state.packages.flatMap((p) => p.files)),
    ...table("System prompts", state.prompts),
    ...table("Tool lists", state.tools),
    "## Sampling settings",
    "",
    ...state.sampling.flatMap(({ name, settings }) => [
      `### ${name}`,
      "",
      ...(settings.length
        ? settings.map(({ file, setting }) => `- \`${file}\`: \`${setting}\``)
        : ["- none stated"]),
      "",
    ]),
  ]
    .join("\n")
    .replace(/\n*$/, "\n");
}

/** Writes the manifest; refuses a tree that lacks a part of what is to be frozen. */
export function write(root) {
  const state = snapshot(root);
  const lacking = [
    ...(state.ratioRev ? [] : [RATIO_REV]),
    ...state.packages.filter((p) => !p.files.length).map((p) => `harnesses/${p.name}/*.ratio`),
    ...(state.prompts.length ? [] : [`${SYSTEM_PROMPTS.dir}/*${SYSTEM_PROMPTS.suffix}`]),
    ...(state.tools.length ? [] : [`${TOOL_LISTS.dir}/*${TOOL_LISTS.suffix}`]),
  ];
  if (lacking.length) throw new Error(`nothing to freeze at ${lacking.join(", ")}`);
  writeFileSync(path.join(root, MANIFEST), render(state));
}

/** Compares the tree with the manifest: `ok`, and the lines that say why. */
export function check(root) {
  if (!existsSync(path.join(root, MANIFEST))) {
    return { ok: true, lines: [`no ${MANIFEST}: the harnesses are not frozen, nothing to check`] };
  }
  const manifest = read(root, MANIFEST);
  const frozen = new Map(
    [...manifest.matchAll(/^\| `([^`]+)` \| `([0-9a-f]{64})` \|$/gm)].map((m) => [m[1], m[2]]),
  );
  const state = snapshot(root);
  const lines = [];
  const pin = /^RATIO_REV: `([^`]*)`$/m.exec(manifest)?.[1];
  if (pin !== state.ratioRev) lines.push(`${state.ratioRev ? "changed" : "missing"}: ${RATIO_REV}`);
  for (const file of [...new Set([...frozen.keys(), ...state.digests.keys()])].sort(compare)) {
    if (!state.digests.has(file)) lines.push(`missing: ${file}`);
    else if (!frozen.has(file)) lines.push(`added: ${file}`);
    else if (frozen.get(file) !== state.digests.get(file)) lines.push(`changed: ${file}`);
  }
  // The files agree but the manifest does not: an edit by hand, or another version of this script.
  if (!lines.length && manifest !== render(state)) {
    lines.push(`changed: ${MANIFEST} is not what --write makes from this tree`);
  }
  if (lines.length) return { ok: false, lines };
  return { ok: true, lines: [`${MANIFEST} matches the tree (${state.digests.size} files)`] };
}

function main(args) {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  if (args.length === 1 && args[0] === "--write") {
    write(root);
    console.log(`wrote ${MANIFEST}`);
    return 0;
  }
  if (args.length === 1 && args[0] === "--check") {
    const { ok, lines } = check(root);
    for (const line of lines) (ok ? console.log : console.error)(line);
    return ok ? 0 : 1;
  }
  console.error("usage: node scripts/harness-freeze.mjs --write | --check");
  return 2;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  process.exitCode = main(process.argv.slice(2));
}

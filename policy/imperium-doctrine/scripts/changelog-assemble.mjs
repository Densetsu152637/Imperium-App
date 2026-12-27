#!/usr/bin/env node
// Assemble the per-node changelog fragments into the release changelog (format: changelog-assemble/README.md).
//   node tools/changelog-assemble.mjs --version <x.y.z> [--root <repo>] [--dry-run]
// --root is the project to assemble, by default the current folder.
// Reads changelog.d/<node-id-slug>.md, groups the entries by section (Added, Changed, Fixed, Removed, Security, Docs, in
// that order, then by file name), appends one block under the version heading of CHANGELOG-<x.y>.md and deletes the
// fragments it consumed. A bad fragment stops the run before anything is written. Re-running with no fragments is a no-op.
// Exit 0: assembled, or nothing to assemble; 1: a bad fragment, nothing written; 2: usage or I/O error.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

export const SECTIONS = ['Added', 'Changed', 'Fixed', 'Removed', 'Security', 'Docs'];
export const FRAGMENT_DIR = 'changelog.d';
/** A file of this name in changelog.d documents the folder and is never a fragment. */
export const README = 'README.md';
const SLUG_FILE = /^[a-z0-9][a-z0-9-]*\.md$/;
const VERSION = /^(\d+)\.(\d+)\.(\d+)$/;
const FRONT_MATTER = /^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)([\s\S]*)$/;

const ok = (value) => ({ ok: true, value });
const fail = (error) => ({ ok: false, error });

/**
 * Parse one fragment's text: a front matter block whose only key is `section: <one of SECTIONS>`, then the entry.
 * The entry is one markdown bullet (a missing `- ` is added; continuation lines are indented). Headings are refused
 * because they would end a version section of the changelog. Returns { ok, value: { section, entry } } or { ok: false, error }.
 */
export function parseFragment(text) {
  const m = FRONT_MATTER.exec(text.replace(/^﻿/, '').replace(/\r\n/g, '\n'));
  if (!m) return fail('no front matter; start the file with a "---" line, "section: <name>" and a closing "---" line');
  const keys = m[1].split('\n').filter((l) => l.trim() !== '');
  if (keys.length !== 1) return fail('front matter must hold exactly one line, "section: <name>"');
  const kv = /^section:\s*(\S.*?)\s*$/.exec(keys[0]);
  if (!kv) return fail(`front matter line "${keys[0]}" is not "section: <name>"`);
  const section = kv[1];
  if (!SECTIONS.includes(section)) return fail(`unknown section "${section}"; use one of ${SECTIONS.join(', ')}`);
  const lines = m[2].trim().split('\n');
  if (lines.length === 1 && lines[0] === '') return fail('empty entry');
  const problem = structureProblem(lines);
  if (problem) return fail(problem);
  const [first, ...rest] = lines;
  const head = first.startsWith('- ') ? first : `- ${first}`;
  // Strip only the indentation every continuation line shares, so nested lists and code keep their relative indent.
  const indents = rest.filter((l) => l.trim() !== '').map((l) => /^\s*/.exec(l)[0].length);
  const common = indents.length ? Math.min(...indents) : 0;
  const body = rest.map((l) => (l.trim() === '' ? '' : `  ${l.slice(common)}`));
  return ok({ section, entry: [head, ...body].join('\n') });
}

/**
 * The first markdown-structure problem in an entry's lines, or null. A heading outside a code fence would end a changelog
 * section; a fence left open would hide the rest of the changelog. Headings inside a fence are ordinary text.
 */
function structureProblem(lines) {
  let fence = null;
  for (const l of lines) {
    const f = /^\s*(`{3,}|~{3,})/.exec(l);
    if (f) {
      if (fence === null) fence = f[1][0];
      else if (f[1][0] === fence) fence = null;
      continue;
    }
    if (fence === null && /^\s{0,3}#{1,6}(\s|$)/.test(l)) return 'entry has a markdown heading line, which would end a changelog section';
  }
  return fence === null ? null : 'entry has a code fence that is never closed, which would hide the rest of the changelog';
}

/**
 * Read every fragment of a directory, sorted by file name. A missing directory holds no fragments. Any problem (a file
 * that is not a regular `<slug>.md` file, or one that does not parse) is collected: the result is then { ok: false } and lists them all.
 */
export function readFragments(dir) {
  if (!fs.existsSync(dir)) return ok([]);
  const entries = fs.readdirSync(dir, { withFileTypes: true })
    .filter((d) => d.name !== README)
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const problems = [];
  const fragments = [];
  for (const entry of entries) {
    const name = entry.name;
    if (!entry.isFile()) {
      problems.push(`${name}: not a regular file; a fragment must be a plain <node-id-slug>.md file (a symlink, folder or device is refused, not skipped)`);
      continue;
    }
    if (!SLUG_FILE.test(name)) {
      problems.push(`${name}: not a fragment name; use <node-id-slug>.md (lower case, digits and hyphens)`);
      continue;
    }
    const text = fs.readFileSync(path.join(dir, name), 'utf8');
    const parsed = parseFragment(text);
    if (!parsed.ok) problems.push(`${name}: ${parsed.error}`);
    else fragments.push({ file: name, ...parsed.value });
  }
  return problems.length ? fail(problems.join('\n')) : ok(fragments);
}

/** The changelog block for the fragments: one `#### <Section>` per section that has entries, in SECTIONS order. */
export function renderBlock(fragments) {
  const out = [];
  for (const section of SECTIONS) {
    const entries = fragments.filter((f) => f.section === section);
    if (!entries.length) continue;
    if (out.length) out.push('');
    out.push(`#### ${section}`, '');
    for (const e of entries) out.push(e.entry);
  }
  return out.join('\n');
}

/**
 * Put the block at the end of the version's section of a changelog. A missing version heading is appended as
 * `### <version> (unreleased)`. Subheadings (`####`) inside the section do not end it; the next `#`..`###` heading does.
 */
export function insertBlock(text, version, block) {
  const lines = text.replace(/\s+$/, '').split('\n');
  const heading = new RegExp(`^### ${version.replace(/\./g, '\\.')}(\\s|$)`);
  const at = lines.findIndex((l) => heading.test(l));
  if (at === -1) {
    return [...lines, '', `### ${version} (unreleased)`, '', block].join('\n') + '\n';
  }
  let end = lines.findIndex((l, i) => i > at && /^#{1,3} /.test(l));
  if (end === -1) end = lines.length;
  let cut = end;
  while (cut > at + 1 && lines[cut - 1].trim() === '') cut -= 1;
  const after = lines.slice(end);
  return [...lines.slice(0, cut), '', block, ...(after.length ? ['', ...after] : [])].join('\n') + '\n';
}

/**
 * Assemble the fragments of `root` for `version` into CHANGELOG-<x.y>.md. Returns Result: { ok, value: { file, count,
 * fragments, written } } or { ok: false, error }. Nothing is written when any fragment is bad. The changelog is replaced
 * by rename after it is complete; the fragments are deleted only after that.
 */
export function assemble(root, version, { dryRun = false } = {}) {
  const v = VERSION.exec(version);
  if (!v) return fail(`version "${version}" is not x.y.z`);
  const file = `CHANGELOG-${v[1]}.${v[2]}.md`;
  const target = path.join(root, file);
  const dir = path.join(root, FRAGMENT_DIR);
  let read;
  try {
    read = readFragments(dir);
  } catch (e) {
    return fail(`cannot read ${FRAGMENT_DIR}: ${e.message}; nothing written`);
  }
  if (!read.ok) return { ...fail(`bad fragments, nothing written:\n${read.error}`), bad: true };
  const fragments = [...read.value].sort((a, b) => SECTIONS.indexOf(a.section) - SECTIONS.indexOf(b.section)
    || (a.file < b.file ? -1 : a.file > b.file ? 1 : 0));
  if (!fragments.length) return ok({ file, count: 0, fragments: [], written: false });
  let next;
  try {
    const current = fs.existsSync(target) ? fs.readFileSync(target, 'utf8') : `# Changelog ${v[1]}.${v[2]}\n`;
    next = insertBlock(current, version, renderBlock(fragments));
  } catch (e) {
    return fail(`cannot read ${file}: ${e.message}; nothing written`);
  }
  if (dryRun) return ok({ file, count: fragments.length, fragments: fragments.map((f) => f.file), written: false });
  const tmp = `${target}.tmp-${process.pid}`;
  try {
    fs.writeFileSync(tmp, next);
    fs.renameSync(tmp, target);
  } catch (e) {
    removeQuietly(tmp);
    return fail(`cannot write ${file}: ${e.message}; nothing written`);
  }
  const removed = [];
  for (const [i, f] of fragments.entries()) {
    try {
      fs.unlinkSync(path.join(dir, f.file));
      removed.push(f.file);
    } catch (e) {
      const remaining = fragments.slice(i).map((g) => g.file).join(', ');
      return fail(`${file} was written, but ${f.file} could not be deleted (${e.message}); delete these fragments from changelog.d by hand, because a rerun would assemble them twice: ${remaining}`);
    }
  }
  return ok({ file, count: fragments.length, fragments: removed, written: true });
}

/** Remove a file if it exists; a failure here must not hide the error that caused the cleanup. */
function removeQuietly(p) {
  try { fs.rmSync(p, { force: true }); } catch { /* best effort */ }
}

/** Run the CLI; returns { code, out }. */
export function main(argv, defaultRoot = process.cwd()) {
  let parsed;
  try {
    parsed = parseArgs({ args: argv, options: {
      version: { type: 'string' }, root: { type: 'string' }, 'dry-run': { type: 'boolean' },
    }, strict: true, allowPositionals: false });
  } catch (e) {
    return { code: 2, out: `error: ${e.message}` };
  }
  if (!parsed.values.version) return { code: 2, out: 'error: give --version <x.y.z>' };
  const r = assemble(path.resolve(parsed.values.root ?? defaultRoot), parsed.values.version, { dryRun: Boolean(parsed.values['dry-run']) });
  if (!r.ok) {
    return { code: r.bad ? 1 : 2, out: `error: ${r.error}` };
  }
  return { code: 0, out: JSON.stringify({ version: parsed.values.version, ...r.value }, null, 2) };
}

/** True when this module is the process entry point (the CLI), not an import. */
function isMain(metaUrl) {
  try {
    if (!process.argv[1]) return false;
    return fs.realpathSync(path.resolve(process.argv[1])) === fs.realpathSync(fileURLToPath(metaUrl));
  } catch {
    return false;
  }
}

if (isMain(import.meta.url)) {
  const r = main(process.argv.slice(2));
  process.stdout.write(`${r.out}\n`);
  process.exitCode = r.code;
}

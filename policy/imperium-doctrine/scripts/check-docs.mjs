#!/usr/bin/env node
// Docs checker for Imperium Doctrine. No dependencies. See --help.
//
// Per-file rules (scoped by --paths): links and anchors, Role lines, byte budgets, SKILL.md frontmatter, and home
// paths in README.md and the public startup entries. Use placeholder account names in example paths.
// Repository rules (whole tree, skipped when --paths is given). In a plugin checkout (.claude-plugin/plugin.json)
// the doc-map, the rules baseline and the SessionStart script must exist; elsewhere a rule without its input is
// vacuous.
//   conflicts     no tracked text file has a line starting `<<<<<<< `, `>>>>>>> ` or `||||||| `, or a bare
//                 `=======` between them; only the exact paths in CONFIG.conflictMarkerExempt may
//   mapping       scripts/doc-map.json names every file under guides/, workflows/ and profiles/; `done` entries are
//                 validated; --release also fails on `planned` entries
//   descriptions  skill descriptions: a `Role: root` skill starts "Root only." and no other does; a new or edited
//                 description is at most 250 characters and a shared one starts "Use when"
//   roles         the leaf entrance (which must have its Leaf index section) and agent bodies name no `Role: root`
//                 skill outside a "Never" row and link no `Role: root` file; a skill with a `planned` doc-map entry
//                 on its SKILL.md is skipped by these checks and by the "Root only." pairing until it is done; every
//                 leaf-facing file (Role shared or leaf, or a file of a skill that is not Role root) links no
//                 `Role: root` file outside a "Never" row
//   agents        agents/*.md: name equals the file stem, kebab-case; one-line description of at most 200
//                 characters starting "Doctrine leaf:"; unique allowed top-level keys; body `Role: leaf.`
//   budgets       root and leaf startup Doctrine text, skill and agent description totals
//   (every run prints each size budget with what is left, most crowded first, and names untracked .md files)
//   rules         each normative sentence in tests/rules-baseline.json occurs, as a whole normalised sentence, as
//                 many times as the baseline lists it in the rule files reachable from CLAUDE.md and AGENTS.md
//                 (links, `@` imports, skill and agent names); rule files are the entrances, skill and agent
//                 bodies and any file with a Role line
//   lanes         core text (Role line `Lane: core.`, or a core directory) names no host token, links no host-lane file and
//                 links no host-lane section outside a `(Claude lane)` or `(Imperium lane)` section; every such
//                 violation is an error (rule 14). Floor markers of IMPERIUM.md hold the
//                 current hash of their owner section (rule 15)
//   evals         every skills/<name> has an evals/<name>-skill case or a row, with a reason, in the exemption table of
//                 evals/README.md; an exemption for an unknown or covered skill fails
//   privacy       learning/failure-catalog.md holds no email address, token-like secret or real home path; placeholder
//                 users (<user>, $USER, %USERNAME%, user), example domains and git@host: remotes pass; a line marked
//                 <!-- example-path --> is skipped
//   workflows     workflows/*.js: meta is a pure literal (no variables, calls, spreads or interpolation) whose name is the
//                 file stem, with a one-line description and whenToUse; meta.phases equals the phase() titles; every
//                 agentType is doctrine:<agent> with an agents/ file; the body compiles and uses no import, require or
//                 clock/random call; plugin.json `workflows` lists exactly these scripts
//   commands      explicit /doctrine:<name> invocations in command bodies resolve to a command, skill or workflow;
//                 fenced examples are skipped and Markdown link targets follow the link rules
//
// The rules live in scripts/check-docs/: config, files, markdown (helpers), file-rules (per-file rules), docmap,
// conflicts, skills, agents, budgets, rules, evals, privacy, workflow-scripts; repository.mjs runs the repository rules in report order.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { CONFIG } from './check-docs/config.mjs';
import { checkManifests, checkMarkdownFile } from './check-docs/file-rules.mjs';
import { listFiles, makeScope, toPosix, uncountedFiles } from './check-docs/files.mjs';
import {
  collectAnchors, descriptionHash, normalizeRule, normativeSentences, parseFrontmatter, roleOf, ruleUnits, slugify,
  stripCode,
} from './check-docs/markdown.mjs';
import { privacyFinding, publicDiagnosticMessage } from './check-docs/privacy.mjs';
import { checkRepository } from './check-docs/repository.mjs';
import { buildRulesBaseline } from './check-docs/rules.mjs';
import { isMain } from './hooks/lib/hook-io.mjs';

// The public API of the checker; tests and tools import these names from this file.
export {
  CONFIG, buildRulesBaseline, collectAnchors, descriptionHash, normalizeRule, normativeSentences, parseFrontmatter,
  privacyFinding, roleOf, ruleUnits, slugify, stripCode,
};

/** Read-through caches and file sets shared by the checks of one run. */
function makeContext(root, files, add, size) {
  const dirSet = new Set();
  for (const f of files) { let d = dirname(f); while (d !== '.' && !dirSet.has(d)) { dirSet.add(d); d = dirname(d); } }
  const textCache = new Map();
  const anchorCache = new Map();
  const read = (f) => {
    if (!textCache.has(f)) textCache.set(f, readFileSync(join(root, f), 'utf8').replace(/\r\n/g, '\n'));
    return textCache.get(f);
  };
  const anchorsOf = (f) => {
    if (!anchorCache.has(f)) anchorCache.set(f, collectAnchors(read(f)));
    return anchorCache.get(f);
  };
  return { root, files, fileSet: new Set(files), dirSet, add, size, read, anchorsOf };
}

/**
 * Run the docs checks on a checkout.
 * @param {{ root: string, paths?: string[], release?: boolean }} options root: checkout directory; paths: limit the
 *   per-file rules to these files, directories or globs (repository rules are then skipped); release: also fail on
 *   `planned` doc-map entries.
 * @returns {Promise<{ level: 'error' | 'warning', file: string, line: number, msg: string }[]>} findings in report order
 */
export async function check({ root, paths = [], release = false, sizes = [] }) {
  const problems = [];
  const add = (level, file, line, msg) => problems.push({ level, file, line, msg: publicDiagnosticMessage(file, msg) });
  const inScope = makeScope(paths, root);
  const files = listFiles(root).map(toPosix);
  const size = (name, used, limit, unit = 'chars', file = false) => sizes.push({ name, used, limit, unit, file });
  const ctx = makeContext(root, files, add, size);
  const excluded = (f) => CONFIG.excludeDirs.some((d) => f === d || f.startsWith(`${d}/`));
  for (const f of files.filter((p) => p.endsWith('.md') && !excluded(p) && inScope(p))) checkMarkdownFile(ctx, f);
  checkManifests(ctx, inScope, paths.length > 0);
  // Repository rules run on the whole tree only.
  if (!paths.length) await checkRepository({ ...ctx, release });
  return problems;
}

const HELP = [
  'Usage: node scripts/check-docs.mjs [--root <dir>] [--paths <glob|dir|file>...] [--release] [--write-rules-baseline]',
  '  --paths                 check only these files (repository rules are skipped)',
  '  --release               also fail on doc-map entries still `planned`',
  '  --write-rules-baseline  regenerate tests/rules-baseline.json from the tree, then check',
].join('\n');

/** Command-line options: `{ exit }` for --help or a bad argument, else `{ root, paths, release, writeBaseline }`. */
function parseArgs(argv) {
  const opts = { root: resolve(dirname(fileURLToPath(import.meta.url)), '..'), paths: [], release: false, writeBaseline: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--help' || a === '-h') { console.log(HELP); return { exit: 0 }; }
    if (a === '--root') opts.root = resolve(argv[++i]);
    else if (a === '--paths') { while (argv[i + 1] && !argv[i + 1].startsWith('--')) opts.paths.push(argv[++i]); }
    else if (a === '--release') opts.release = true;
    else if (a === '--write-rules-baseline') opts.writeBaseline = true;
    else { console.error(`unknown argument: ${a}`); return { exit: 2 }; }
  }
  return opts;
}

/** Regenerate the rules baseline file from the tree. */
function writeRulesBaseline(root) {
  const b = buildRulesBaseline(root);
  mkdirSync(dirname(join(root, CONFIG.rulesBaseline)), { recursive: true });
  writeFileSync(join(root, CONFIG.rulesBaseline), `${JSON.stringify(b, null, 2)}\n`);
  console.log(`check-docs: wrote ${b.rules.length} rules to ${CONFIG.rulesBaseline}`);
}

/** How many of the per-file budgets the report lists; every other budget is always listed. */
export const FILES_LISTED = 10;

/** One line per size budget, most crowded (highest share used) first. */
export function sizeReport(sizes) {
  const sorted = [...sizes].sort((a, b) => b.used / b.limit - a.used / a.limit);
  let files = 0;
  const shown = sorted.filter((s) => !s.file || ++files <= FILES_LISTED);
  const lines = shown.map((s) => `budget: ${s.name}: ${s.used} of ${s.limit} ${s.unit}, ${s.limit - s.used} left`);
  if (files > FILES_LISTED) lines.push(`budget: ${files - FILES_LISTED} less crowded file(s) not listed`);
  return lines;
}

/** CLI entry point; returns the process exit code. */
async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if ('exit' in opts) return opts.exit;
  if (opts.writeBaseline) writeRulesBaseline(opts.root);
  const sizes = [];
  const problems = await check({ ...opts, sizes });
  for (const p of problems) console.log(`${p.file}:${p.line}: ${p.level === 'warning' ? 'warning: ' : ''}${p.msg}`);
  for (const line of sizeReport(sizes)) console.log(line);
  const skipped = uncountedFiles(opts.root);
  if (skipped.length) console.log(`check-docs: not counted (untracked): ${skipped.join(', ')}`);
  const errors = problems.filter((p) => p.level === 'error').length;
  console.log(`check-docs: ${errors} error(s), ${problems.length - errors} warning(s)`);
  return errors ? 1 : 0;
}

if (isMain(import.meta.url)) process.exitCode = await main();

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { LINK_RE, collectAnchors, stripCode } from '../../check-docs/markdown.mjs';
import { knownPaths, resolveLink } from './links.mjs';
import { LOCK_NAME, packaged, renderPackage } from './pack.mjs';

const forbidden = /\$\{CLAUDE_PLUGIN_(?:ROOT|DATA)\}|subagent_type|SendMessage|TaskStop|mcp__|Lane: claude\.|SessionStart hook|the Skill tool|\(Claude lane\)/;

function instruction(path, bytes) {
  const text = bytes.toString().replaceAll('\r\n', '\n');
  if (path.endsWith('.md')) return text;
  if (!path.endsWith('.toml')) return null;
  const field = /^developer_instructions = (".*")$/m.exec(text);
  if (!field) return '';
  return JSON.parse(field[1]);
}

function linkProblems(line, file, paths, anchors) {
  const problems = [];
  for (const match of line.matchAll(LINK_RE)) {
    const raw = match[1].replace(/^<|>$/g, '');
    if (!raw || /^[a-z][a-z0-9+.-]*:|^\/\//i.test(raw)) continue;
    const target = resolveLink(file, raw);
    if (!target || !paths.has(target.path)) {
      problems.push(`unresolved link ${raw}`);
      continue;
    }
    const anchor = target.suffix.split('#')[1];
    if (anchor && anchors.has(target.path) && !anchors.get(target.path).has(anchor)) problems.push(`unknown anchor ${raw}`);
  }
  return problems;
}

const skillPath = /^skills\/[^/]+\/SKILL\.md$/;
const fenceMarker = /^ {0,3}(~{3,}|`{3,})[ \t]*(\S*)/;
const argumentMention = /\$(?:ARGUMENTS\b|\{ARGUMENTS\})/;
const printfStatement = /^[ \t]*printf[ \t]+(?:'%s\\n'|"%s\\n")[ \t]+(\S+)(?:[ \t]+#.*)?[ \t]*$/;
const printfArguments = new Map(['$ARGUMENTS', '${ARGUMENTS}'].flatMap((argument) => [
  [argument, 'expansion'],
  ['"' + argument + '"', 'expansion'],
  ["'" + argument + "'", 'literal'],
  ['\\' + argument, 'literal'],
  ['"\\' + argument + '"', 'literal'],
]));

function statementKind(line) {
  if (/^[ \t]*(?:#.*)?$/.test(line)) return 'literal';
  const statement = printfStatement.exec(line);
  return printfArguments.get(statement?.[1]) ?? 'unsupported';
}

function skillProblem(projected, origin, line, problem) {
  return `${projected}:${line} (origin ${origin}): ${problem}`;
}

/** Match expansion only when an entire closed Bash/sh example fits the documented grammar. */
function shellProblems(text, projected, origin) {
  if (!argumentMention.test(text)) return [];
  const lines = text.split('\n');
  const problems = [];
  let fence = null;
  for (const [index, line] of lines.entries()) {
    const marker = fenceMarker.exec(line);
    if (!marker) continue;
    if (!fence) {
      fence = { delimiter: marker[1], dialect: marker[2].toLowerCase(), start: index };
      continue;
    }
    if (marker[2] || marker[1][0] !== fence.delimiter[0] || marker[1].length < fence.delimiter.length) continue;
    const { dialect, start } = fence;
    fence = null;
    if (dialect !== 'bash' && dialect !== 'sh') continue;
    const kinds = lines.slice(start + 1, index).map(statementKind);
    if (kinds.includes('unsupported')) continue;
    for (const [offset, kind] of kinds.entries()) {
      if (kind !== 'expansion') continue;
      problems.push(skillProblem(projected, origin, start + offset + 2, 'unbound $ARGUMENTS in shell example'));
    }
  }
  return problems;
}

function isDescription(value) {
  try {
    const scalar = JSON.parse(value);
    return typeof scalar === 'string' && scalar.trim().length > 0;
  } catch {
    return false;
  }
}

/** The generated stub contract is narrower than the source skill's frontmatter. */
function stubProblems(text, projected, origin) {
  const lines = text.split('\n');
  const end = lines.indexOf('---', 1);
  const problem = (line, description) => skillProblem(projected, origin, line, description);
  if (lines[0] !== '---' || end < 0) return [problem(1, 'missing generated frontmatter')];
  const seen = new Set();
  const problems = lines.slice(1, end).flatMap((line, index) => {
    const [, key, value] = /^([\w-]+):[ \t]*(.*)$/.exec(line) ?? [];
    if (!key) return [problem(index + 2, 'malformed frontmatter entry')];
    if (key !== 'name' && key !== 'description') return [problem(index + 2, `unsupported key ${key}`)];
    if (seen.has(key)) return [problem(index + 2, `duplicate key ${key}`)];
    seen.add(key);
    const valid = key === 'name' ? /^[a-z0-9-]+$/.test(value) : isDescription(value);
    return valid ? [] : [problem(index + 2, `malformed value for ${key}`)];
  });
  return [...problems, ...['name', 'description'].filter((key) => !seen.has(key)).map((key) => problem(1, `missing key ${key}`))];
}

function codexSkillProblems(host, docs) {
  const roots = host.skills.roots.filter((root) => root !== 'skills');
  const problems = [];
  for (const [origin, body] of docs) {
    if (!skillPath.test(origin)) continue;
    problems.push(...shellProblems(body, origin, origin));
    for (const root of roots) {
      const projected = `${root}/${origin.slice('skills/'.length)}`;
      const stub = docs.get(projected);
      if (stub === undefined) {
        problems.push(skillProblem(projected, origin, 1, 'missing generated stub'));
        continue;
      }
      problems.push(...stubProblems(stub, projected, origin), ...shellProblems(stub, projected, origin));
    }
  }
  return problems;
}

/** Check the package's Markdown and generated agent instructions against the paths actually present. */
export function lintInstructions(host, contents) {
  const paths = knownPaths([...contents.keys()]);
  const docs = [...contents].map(([file, bytes]) => [file, instruction(file, bytes)]).filter(([, text]) => text !== null);
  const anchors = new Map(docs.map(([file, text]) => [file, collectAnchors(text)]));
  const problems = [host.entry.file, host.doc, 'workflows/AGENTS.root.md', 'workflows/AGENTS.leaf.md']
    .filter((file) => !contents.has(file)).map((file) => `missing ${file}`);
  for (const [file, text] of docs) {
    if (!text.trim()) problems.push(`${file}: empty instructions`);
    const bad = forbidden.exec(text);
    if (bad && file !== host.doc) problems.push(`${file}: unexpected ${bad[0]}`);
    stripCode(text).forEach((line, i) => {
      for (const p of linkProblems(line, file, paths, anchors)) problems.push(`${file}:${i + 1}: ${p}`);
    });
  }
  if (host.id === 'codex') problems.push(...codexSkillProblems(host, new Map(docs)));
  return problems.map((p) => `${host.id}: ${p}`);
}

/** Lint a built directory by its lock identity or render fresh packages in memory. */
export function lintPackages(hosts, root, dir) {
  const portable = hosts.filter((h) => h.entry.mode !== 'plugin');
  if (!dir) return portable.flatMap((h) => lintInstructions(h, renderPackage(h, { root }).contents));
  const { host } = JSON.parse(readFileSync(join(dir, LOCK_NAME), 'utf8'));
  const selected = portable.find((h) => h.id === host);
  if (!selected) return [`expected a selected non-Claude host, got ${host}`];
  const contents = new Map(packaged(dir).map((file) => [file, readFileSync(join(dir, file))]));
  return lintInstructions(selected, contents);
}

// Per-file rules of the docs checker (scoped by --paths): byte and line budgets, Role lines, SKILL.md frontmatter,
// links and anchors, plugin manifests. Each rule reports through ctx.add(level, file, line, message).
import { existsSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { CONFIG } from './config.mjs';
import { toPosix } from './files.mjs';
import { FRONTMATTER_FIELD, LINK_RE, PLUGIN_ROOT_PREFIX, parseFrontmatter, stripCode } from './markdown.mjs';
import { publicHomePathLines } from './privacy.mjs';

const SKILL_FILE_RE = /^skills\/[^/]+\/SKILL\.md$/;

/** Number of text lines, not counting the empty piece after a final newline. */
const countLines = (text) => (text.endsWith('\n') ? text.split('\n').length - 1 : text.split('\n').length);

/** Rule 3: SKILL.md line limit; byte budget for every other file outside the exempt directories. */
function checkBudget(ctx, f, text, isSkill) {
  if (isSkill) {
    const lineCount = countLines(text);
    ctx.size?.(f, lineCount, CONFIG.skillMaxLines, 'lines', true);
    if (lineCount > CONFIG.skillMaxLines) ctx.add('error', f, 1, `SKILL.md has ${lineCount} lines (max ${CONFIG.skillMaxLines})`);
    return;
  }
  if (!Object.hasOwn(CONFIG.fileBudgets, f) && CONFIG.budgetExemptDirs.some((d) => f.startsWith(`${d}/`))) return;
  const bytes = statSync(join(ctx.root, f)).size;
  const max = CONFIG.fileBudgets[f] ?? (CONFIG.entryFiles.includes(f) ? CONFIG.entryBudgetBytes : CONFIG.otherBudgetBytes);
  ctx.size?.(f, bytes, max, 'bytes', true);
  if (bytes > max) ctx.add('error', f, 1, `file is ${bytes} bytes (budget ${max})`);
}

/** Rule 2: H1 on line 1 and a Role line on line 3 of every guide, workflow, template and profile. */
function checkRoleLine(ctx, f, text, isSkill) {
  const top = f.split('/')[0];
  if (isSkill || !CONFIG.roleDirs.includes(top) || !f.includes('/')) return;
  if (CONFIG.githubTemplateDirs.some((d) => f.startsWith(`${d}/`))) return;
  const ls = text.split('\n');
  if (!/^# \S/.test(ls[0] ?? '')) ctx.add('error', f, 1, 'line 1 must be an H1');
  if (!CONFIG.roleLine.test(ls[2] ?? '')) ctx.add('error', f, 3, 'line 3 must match "Role: (root|leaf|shared). [Lane: (core|claude|imperium|codex|antigravity).] Load when: <text>"');
}

/** Rule 4 (name): present, kebab-case and equal to the folder. */
function checkSkillName(ctx, f, fm, folder) {
  if (!fm.name) ctx.add('error', f, 1, 'frontmatter `name` missing');
  else if (!/^[a-z0-9]+(-[a-z0-9]+)*$/.test(fm.name)) ctx.add('error', f, 1, `skill name "${fm.name}" is not kebab-case`);
  else if (fm.name !== folder) ctx.add('error', f, 1, `skill name "${fm.name}" does not equal folder "${folder}"`);
}

/** Rule 4 (description): present and within the length limits. */
function checkSkillDescription(ctx, f, fm) {
  if (!fm.description) ctx.add('error', f, 1, 'frontmatter `description` missing or empty');
  else if (fm.description.length > CONFIG.descriptionMax) ctx.add('error', f, 1, `description is ${fm.description.length} chars (max ${CONFIG.descriptionMax})`);
  else if (fm.description.length > CONFIG.descriptionWarn) ctx.add('warning', f, 1, `description is ${fm.description.length} chars (above ${CONFIG.descriptionWarn})`);
}

/** Check reserved prefixes and separators in the supported plain-scalar syntax. */
function checkUnquotedScalars(ctx, f, text) {
  const raw = text.split(/\r?\n/);
  for (let i = 1; i < raw.length && raw[i] !== '---'; i++) {
    const field = FRONTMATTER_FIELD.exec(raw[i]);
    if (!field || /^["'>|]/.test(field[2])) continue;
    if (/^[@`]/.test(field[2])) {
      ctx.add('error', f, i + 1, `frontmatter \`${field[1]}\` starts with a reserved YAML indicator; quote the value`);
    } else if (/: | #/.test(field[2])) {
      ctx.add('error', f, i + 1, `frontmatter \`${field[1]}\` contains ': ' or ' #'; quote the value`);
    }
  }
}

/** Rule 4: SKILL.md frontmatter. */
function checkSkillFrontmatter(ctx, f, text, isSkill) {
  if (!isSkill) return;
  const fm = parseFrontmatter(text);
  if (!fm) { ctx.add('error', f, 1, 'missing YAML frontmatter'); return; }
  checkSkillName(ctx, f, fm, f.split('/')[1]);
  checkSkillDescription(ctx, f, fm);
  for (const k of CONFIG.forbiddenSkillKeys) if (k in fm) ctx.add('error', f, 1, `frontmatter key \`${k}\` is not allowed`);
  checkUnquotedScalars(ctx, f, text);
}

/** Link and reference-definition targets of a file with their line numbers, code excluded. */
function linkRefs(text) {
  const refs = [];
  stripCode(text).forEach((line, i) => {
    for (const m of line.matchAll(LINK_RE)) refs.push([i + 1, m[1].replace(/^<|>$/g, '')]);
    const d = /^ {0,3}\[[^\]]+\]:\s*(\S+)/.exec(line);
    if (d) refs.push([i + 1, d[1].replace(/^<|>$/g, '')]);
  });
  return refs;
}

/** Rule 1 (anchor): the heading anchor a link names exists in its Markdown target. */
function checkAnchor(ctx, f, ln, linkLabel, anchor, relClean) {
  let a = anchor;
  try { a = decodeURIComponent(a); } catch { /* keep */ }
  const anchors = ctx.anchorsOf(relClean);
  if (!anchors.has(a) && !anchors.has(a.toLowerCase())) ctx.add('error', f, ln, `anchor not found: ${linkLabel}`);
}

/** Rule 1: one link, resolved against the file or the plugin root; missing targets and anchors are reported. */
function checkLink(ctx, f, ln, raw, linkLabel) {
  if (!raw) return;
  if (/^[a-z][a-z0-9+.-]*:/i.test(raw) || raw.startsWith('//')) return; // http(s), mailto, D:/ etc.
  let target = raw;
  if (target.startsWith(PLUGIN_ROOT_PREFIX)) target = target.slice(PLUGIN_ROOT_PREFIX.length);
  else if (target.startsWith('/')) return;
  const hashAt = target.indexOf('#');
  let pathPart = hashAt >= 0 ? target.slice(0, hashAt) : target;
  const anchor = hashAt >= 0 ? target.slice(hashAt + 1) : '';
  pathPart = pathPart.split('?')[0];
  try { pathPart = decodeURIComponent(pathPart); } catch { /* keep */ }
  // A changelog fragment is assembled into a root-level CHANGELOG file, so its links resolve from the repository root.
  const fromRoot = raw.startsWith(PLUGIN_ROOT_PREFIX) || f.startsWith('changelog.d/');
  const base = fromRoot ? ctx.root : resolve(ctx.root, dirname(f));
  const rel = pathPart === '' ? f : toPosix(relative(ctx.root, resolve(base, pathPart)));
  if (rel.startsWith('..')) { ctx.add('error', f, ln, `link "${linkLabel}" escapes the repository`); return; }
  const relClean = rel.replace(/\/$/, '') || '.';
  const onDisk = existsSync(join(ctx.root, relClean)) ? statSync(join(ctx.root, relClean)) : null;
  const isFile = ctx.fileSet.has(relClean) || !!onDisk?.isFile();
  const isDir = relClean === '.' || ctx.dirSet.has(relClean) || !!onDisk?.isDirectory();
  if (!isFile && !isDir) {
    const optional = CONFIG.optionalMissingPrefixes.some((p) => relClean === p.replace(/\/$/, '') || relClean.startsWith(p));
    ctx.add(optional ? 'warning' : 'error', f, ln, `${optional ? 'optional ' : ''}link target not found: ${linkLabel}`);
    return;
  }
  if (anchor && isFile && relClean.endsWith('.md')) checkAnchor(ctx, f, ln, linkLabel, anchor, relClean);
}

/** Rule 1: every link of a file. */
function checkLinks(ctx, f, text) {
  const links = linkRefs(text);
  const homePathLines = publicHomePathLines(f, text, links);
  for (const [line, target] of links) {
    const linkLabel = homePathLines.has(line) ? '[redacted link target]' : target;
    checkLink(ctx, f, line, target, linkLabel);
  }
  for (const line of [...homePathLines].sort((a, b) => a - b)) {
    ctx.add('error', f, line, 'home path in public documentation: replace the account segment with a placeholder');
  }
}

/** Rules 1-4 for one Markdown file, in the order the findings are reported. */
export function checkMarkdownFile(ctx, f) {
  const text = ctx.read(f);
  const isSkill = SKILL_FILE_RE.test(f);
  checkBudget(ctx, f, text, isSkill);
  checkRoleLine(ctx, f, text, isSkill);
  checkSkillFrontmatter(ctx, f, text, isSkill);
  checkLinks(ctx, f, text);
}

/** Rule 5: plugin manifests parse and carry a `name`. */
export function checkManifests(ctx, inScope, scoped) {
  for (const m of ['.claude-plugin/plugin.json', '.claude-plugin/marketplace.json']) {
    if (!existsSync(join(ctx.root, m))) continue;
    if (!inScope(m) && scoped) continue;
    try {
      const j = JSON.parse(readFileSync(join(ctx.root, m), 'utf8'));
      if (typeof j.name !== 'string' || !j.name) ctx.add('error', m, 1, 'manifest has no `name`');
    } catch (e) { ctx.add('error', m, 1, `invalid JSON: ${e.message}`); }
  }
}

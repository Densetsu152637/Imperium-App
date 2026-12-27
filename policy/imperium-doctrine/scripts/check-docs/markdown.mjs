// Markdown parsing helpers of the docs checker: code stripping, anchors, frontmatter, Role lines, links, rule units.
import { createHash } from 'node:crypto';
import { dirname, relative, resolve } from 'node:path';
import { CONFIG } from './config.mjs';
import { toPosix } from './files.mjs';

export const PLUGIN_ROOT_PREFIX = '${CLAUDE_PLUGIN_ROOT}/';
export const LINK_RE = /!?\[[^\]]*\]\(\s*(<[^>]*>|[^)\s]*)(?:\s+(?:"[^"]*"|'[^']*'))?\s*\)/g;

// Block continuations are needed only to measure the indentation at which a fence begins.
const QUOTE_PREFIX = /^ {0,3}> ?/;
const LIST_PREFIX = /^( {0,3}(?:[-+*]|([0-9]{1,9})[.)]))( +|$)/;
const THEMATIC_BREAK = /^ {0,3}(?:(?:\* *){3,}|(?:- *){3,}|(?:_ *){3,})$/;
const HEADING_MARKER = /^ {0,3}#{1,6}(?: |$)/;
const SETEXT_UNDERLINE = /^ {0,3}(?:=+|-+) *$/;
const FENCE_MARKER = /^ {0,3}(`{3,}|~{3,})/;

function expandTabs(line) {
  let addedSpaces = 0;
  return line.replace(/\t/g, (_, index) => {
    const width = 4 - (index + addedSpaces) % 4;
    addedSpaces += width - 1;
    return ' '.repeat(width);
  });
}

function continueContainers(line, containers) {
  const active = [];
  let content = line;
  for (const container of containers) {
    const prefix = container.type === 'quote'
      ? QUOTE_PREFIX.exec(content)?.[0]
      : ' '.repeat(container.indent);
    if (container.type === 'list' && !content.trim()) {
      active.push(container);
    } else if (prefix && content.startsWith(prefix)) {
      content = content.slice(prefix.length);
      active.push(container);
    } else {
      break;
    }
  }
  return { active, content };
}

function openContainers(line, active, precedingParagraph, previousListMarker) {
  const containers = [...active];
  let content = line;
  let inParagraph = precedingParagraph;
  for (;;) {
    const quote = QUOTE_PREFIX.exec(content);
    if (quote) {
      containers.push({ type: 'quote' });
      content = content.slice(quote[0].length);
      inParagraph = false;
      continue;
    }
    const list = LIST_PREFIX.exec(content);
    if (!list || THEMATIC_BREAK.test(content)) return { containers, content, inParagraph };
    const [, marker, startNumber, spaces] = list;
    const delimiter = marker.at(-1);
    const sibling = delimiter === previousListMarker;
    // Only a fresh list must satisfy the paragraph-interruption rules.
    if (inParagraph && !sibling && ((startNumber && Number(startNumber) !== 1) || !content.slice(list[0].length).trim())) {
      return { containers, content, inParagraph };
    }
    const padding = spaces.length > 4 ? 1 : Math.max(1, spaces.length);
    const indent = marker.length + padding;
    containers.push({ type: 'list', indent, delimiter });
    content = content.slice(indent);
    inParagraph = false;
  }
}

/** Blank fenced code blocks while preserving line structure and inline code. */
export function stripFencedCode(text) {
  let containers = [];
  let fence = null;
  let paragraph = false;
  return text.split('\n').map((line) => {
    const continued = continueContainers(expandTabs(line), containers);
    if (fence && continued.active.length === containers.length) {
      const closing = FENCE_MARKER.exec(continued.content);
      if (closing && closing[1][0] === fence[0] && closing[1].length >= fence.length
        && /^\s*$/.test(continued.content.slice(closing[0].length))) fence = null;
      return '';
    }
    // Leaving a list item or block quote implicitly closes its unclosed fence.
    fence = null;
    const previousListMarker = containers[continued.active.length]?.delimiter;
    const opened = openContainers(continued.content, continued.active, paragraph, previousListMarker);
    const { content, inParagraph } = opened;
    const marker = FENCE_MARKER.exec(content);
    if (!marker || (marker[1][0] === '`' && content.slice(marker[0].length).includes('`'))) {
      paragraph = Boolean(content.trim() && !HEADING_MARKER.test(content) && !THEMATIC_BREAK.test(content)
        && (inParagraph ? !SETEXT_UNDERLINE.test(content) : !content.startsWith('    ')));
      // An unmarked continuation of a paragraph retains its list-item or quote context.
      if (!(paragraph && inParagraph)) containers = opened.containers;
      return line;
    }
    containers = opened.containers;
    paragraph = false;
    fence = marker[1];
    return '';
  });
}

/** Blank fenced code blocks and inline code, preserving line structure. */
export function stripCode(text) {
  return stripFencedCode(text).map((line) => line.replace(/(`+)[^`\n]*?\1/g, (s) => ' '.repeat(s.length)));
}

/** GitHub-style anchor slug of a heading's text. */
export function slugify(heading) {
  let t = heading
    .replace(/<[^>]+>/g, '')
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/[`*~]/g, '')
    .replace(/(^|[^\w])_+|_+($|[^\w])/g, '$1$2')
    .trim().toLowerCase();
  t = t.replace(/[^\p{L}\p{N}\p{M}_\- ]/gu, '').replace(/ /g, '-');
  return t;
}

/** Set of heading anchors (with duplicate suffixes) and explicit `<a id>` anchors of a Markdown text. */
export function collectAnchors(text) {
  const anchors = new Set();
  const counts = new Map();
  const lines = stripCode(text);
  for (const line of lines) {
    const h = /^ {0,3}#{1,6}\s+(.*?)(?:\s+#+\s*)?$/.exec(line);
    if (h) {
      const base = slugify(h[1]);
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      anchors.add(n === 0 ? base : `${base}-${n}`);
    }
    for (const a of line.matchAll(/<a\s+[^>]*?(?:id|name)\s*=\s*["']([^"']+)["']/gi)) anchors.add(a[1]);
  }
  return anchors;
}

// The supported top-level key syntax excludes indented continuations.
export const FRONTMATTER_FIELD = /^([A-Za-z0-9_-]+):\s*(.*)$/;

/** YAML frontmatter as a flat key to string map (folded values joined), or null when there is none. */
export function parseFrontmatter(text) {
  const lines = text.split(/\r?\n/);
  if (lines[0] !== '---') return null;
  const end = lines.indexOf('---', 1);
  if (end < 0) return null;
  const data = {};
  let key = null;
  for (let i = 1; i < end; i++) {
    const m = FRONTMATTER_FIELD.exec(lines[i]);
    if (m) {
      key = m[1];
      let v = m[2].trim();
      if (/^[>|][+-]?$/.test(v)) v = '';
      data[key] = v;
    } else if (key && /^\s+\S/.test(lines[i])) {
      data[key] = `${data[key]} ${lines[i].trim()}`.trim();
    }
  }
  for (const k of Object.keys(data)) {
    const v = data[k];
    if (/^"(.*)"$/s.test(v) || /^'(.*)'$/s.test(v)) data[k] = v.slice(1, -1);
  }
  return data;
}

/** Text after the frontmatter (the whole text when there is none). */
export function body(text) {
  const lines = text.split('\n');
  if (lines[0] !== '---') return text;
  const end = lines.indexOf('---', 1);
  return end < 0 ? text : lines.slice(end + 1).join('\n');
}

/** The first `Role:` line's role among the first lines of the body, or null. */
export function roleOf(text) {
  const lines = body(text).split('\n').slice(0, 30);
  for (const l of lines) {
    const m = /^Role: (root|leaf|shared)\b/.exec(l);
    if (m) return m[1];
  }
  return null;
}

/** Short stable hash of a skill description, for the legacy-description list. */
export function descriptionHash(d) {
  return createHash('sha256').update(String(d)).digest('hex').slice(0, 16);
}

/** The text of a `## heading` section (to the next heading of the same or higher level), or null. */
export function section(text, heading) {
  const lines = text.split('\n');
  const start = lines.findIndex((l) => new RegExp(`^(#{1,6})\\s+${heading.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*$`).test(l));
  if (start < 0) return null;
  const level = /^#+/.exec(lines[start])[0].length;
  let end = lines.length;
  for (let i = start + 1; i < lines.length; i++) {
    const h = /^(#{1,6})\s/.exec(lines[i]);
    if (h && h[1].length <= level) { end = i; break; }
  }
  return { start, lines: lines.slice(start, end) };
}

/** Repository-relative path a link in file f points to (anchor dropped), or null for external or escaping links. */
export function linkRel(root, f, raw) {
  const r = String(raw).replace(/^<|>$/g, '');
  if (!r || /^[a-z][a-z0-9+.-]*:/i.test(r) || r.startsWith('//')) return null;
  let t = r;
  let fromRoot = false;
  if (t.startsWith(PLUGIN_ROOT_PREFIX)) { t = t.slice(PLUGIN_ROOT_PREFIX.length); fromRoot = true; } else if (t.startsWith('/')) return null;
  let p = t.split('#')[0].split('?')[0];
  try { p = decodeURIComponent(p); } catch { /* keep */ }
  if (p === '') return f;
  const rel = toPosix(relative(root, resolve(root, fromRoot ? '.' : dirname(f), p)));
  return rel.startsWith('..') ? null : rel;
}

/** Markdown units a rule can live in: paragraphs, list items and table cells (headings and code dropped). */
export function ruleUnits(text) {
  const lines = body(text.replace(/\r\n/g, '\n')).split('\n');
  const units = [];
  let cur = null;
  let fence = null;
  const flush = () => { if (cur !== null && cur.trim()) units.push(cur); cur = null; };
  for (const line of lines) {
    const fm = /^ {0,3}(`{3,}|~{3,})/.exec(line);
    if (fence) { if (fm && fm[1][0] === fence[0] && fm[1].length >= fence.length) fence = null; continue; }
    if (fm) { flush(); fence = fm[1]; continue; }
    if (!line.trim() || /^ {0,3}#{1,6}\s/.test(line)) { flush(); continue; }
    if (/^\s*\|/.test(line)) {
      flush();
      if (/^\s*\|[\s:|-]+\|?\s*$/.test(line)) continue;
      for (const c of line.trim().replace(/^\||\|$/g, '').split('|')) if (c.trim()) units.push(c);
      continue;
    }
    const item = /^\s*(?:[-*+]|\d+[.)])\s+/.exec(line);
    if (item) { flush(); cur = line.slice(item[0].length); continue; }
    cur = cur === null ? line : `${cur} ${line}`;
  }
  flush();
  return units.map(normalizeRule).filter(Boolean);
}

/** Whitespace, link targets, inline-code ticks, bold markers and HTML anchors do not change a rule. */
export function normalizeRule(s) {
  return String(s)
    .replace(/<a\s[^>]*>\s*<\/a>/gi, '')
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/`/g, '')
    .replace(/\*\*|__/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

/** Normative sentences of a file, every occurrence in order: sentences of its units containing never, must, only,
 *  always or do not. */
export function normativeSentences(text) {
  const out = [];
  for (const u of ruleUnits(text)) {
    for (const s of u.split(/(?<=[.!?])\s+(?=[A-Z(["'])/)) {
      const t = s.trim();
      if (t && CONFIG.normative.test(t)) out.push(t);
    }
  }
  return out;
}

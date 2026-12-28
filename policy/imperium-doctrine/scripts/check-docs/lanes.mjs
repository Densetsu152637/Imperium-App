// Rules 14 and 15 of the docs checker: lane purity and floor markers. The two-lane design numbers these
// rules 11 and 12; the checker's rules 11 to 13 already exist (rules reachability, evals, privacy).
//   Rule 14  core text names no host token, links no host-lane file and links no host-lane section, except inside a
//            `(Claude lane)` or `(Imperium lane)` section. Every violation is an error.
//   Rule 15  every `<!-- floor: <owner path>#<anchor> <sha8> -->` marker of the Lane B entry holds the current hash of
//            its owner section. On while CONFIG.lanes.floorMarkersActive is true.
import { createHash } from 'node:crypto';
import { CONFIG } from './config.mjs';
import { LINK_RE, PLUGIN_ROOT_PREFIX, body, collectAnchors, linkRel, normalizeRule, slugify } from './markdown.mjs';

const LANE_TAG_RE = /^Role: (?:root|leaf|shared)\. Lane: (core|claude|imperium|codex|antigravity)\./;
const HEADING_RE = /^ {0,3}(#{1,6})\s+(.*?)(?:\s+#+\s*)?$/;
const FENCE_RE = /^ {0,3}(`{3,}|~{3,})/;

/** The Lane tag on a file's Role line (first lines of its body), or null. */
export function laneTag(text) {
  for (const l of body(text).split('\n').slice(0, 30)) {
    const m = LANE_TAG_RE.exec(l);
    if (m) return m[1];
    if (/^Role: /.test(l)) return null;
  }
  return null;
}

/** Lane of a file: its Role line tag, else the first matching path default, else null (not lane-checked). */
export function laneOf(f, text) {
  const tag = text === null ? null : laneTag(text);
  if (tag) return tag;
  const hit = CONFIG.lanes.pathDefaults.find(([p]) => (p.endsWith('/') ? f.startsWith(p) : f === p));
  return hit ? hit[1] : null;
}

/**
 * Host-lane spans of a text: for each line, whether it lies inside a `(Claude lane)` or `(Imperium lane)` section
 * (to the next heading of the same or higher level). Headings inside code fences are not headings.
 * @returns {boolean[]} one flag per line of `lines`
 */
export function hostSpans(lines) {
  const out = [];
  let fence = null;
  let spanLevel = 0;
  for (const line of lines) {
    const fm = FENCE_RE.exec(line);
    if (fence) {
      if (fm && fm[1][0] === fence[0] && fm[1].length >= fence.length) fence = null;
    } else if (fm) {
      fence = fm[1];
    } else {
      const h = HEADING_RE.exec(line);
      if (h) {
        if (spanLevel && h[1].length <= spanLevel) spanLevel = 0;
        if (!spanLevel && CONFIG.lanes.sectionSuffix.test(h[2])) spanLevel = h[1].length;
      }
    }
    out.push(spanLevel > 0);
  }
  return out;
}

/** Anchors of the host-lane sections of a text. */
function hostAnchors(text) {
  const lines = text.split('\n');
  const spans = hostSpans(lines);
  const all = collectAnchors(text);
  const out = new Set();
  const counts = new Map();
  let fence = null;
  lines.forEach((line, i) => {
    const fm = FENCE_RE.exec(line);
    if (fence) { if (fm && fm[1][0] === fence[0] && fm[1].length >= fence.length) fence = null; return; }
    if (fm) { fence = fm[1]; return; }
    const h = HEADING_RE.exec(line);
    if (!h) return;
    const base = slugify(h[2]);
    const n = counts.get(base) ?? 0;
    counts.set(base, n + 1);
    const anchor = n === 0 ? base : `${base}-${n}`;
    if (spans[i] && all.has(anchor)) out.add(anchor);
  });
  return out;
}

/** Count of each violation key ("token", "link:<target>[#anchor]" or "link:pack-root") of one core file, with the first line of each. */
function scanFile(repo, f, text) {
  const lines = body(text).split('\n');
  const offset = text.split('\n').length - lines.length;
  const spans = hostSpans(lines);
  const found = new Map();
  const hit = (key, ln) => {
    const e = found.get(key) ?? { count: 0, line: ln };
    e.count += 1;
    found.set(key, e);
  };
  lines.forEach((line, i) => {
    if (spans[i]) return;
    const ln = offset + i + 1;
    for (const t of CONFIG.lanes.hostTokens) {
      let from = 0;
      const hay = t.ignoreCase ? line.toLowerCase() : line;
      const needle = t.ignoreCase ? t.text.toLowerCase() : t.text;
      for (let at = hay.indexOf(needle, from); at >= 0; at = hay.indexOf(needle, from)) { hit(t.text, ln); from = at + needle.length; }
    }
    for (const m of line.matchAll(LINK_RE)) {
      // Agent bodies keep the placeholder: no loader states a base folder for their relative links.
      if (!f.startsWith('agents/') && m[1].replace(/^</, '').startsWith(PLUGIN_ROOT_PREFIX)) hit('link:pack-root', ln);
      const target = linkRel(repo.root, f, m[1]);
      if (!target || target === f || !repo.has(target)) continue;
      const tText = target.endsWith('.md') ? repo.read(target) : null;
      const lane = laneOf(target, tText);
      if (lane && lane !== 'core' && !CONFIG.lanes.hostEntries.includes(target)) { hit(`link:${target}`, ln); continue; }
      const anchor = /#([^)\s>]*)/.exec(m[1])?.[1];
      if (anchor && tText && hostAnchors(tText).has(decodeURIComponent(anchor))) hit(`link:${target}#${anchor}`, ln);
    }
  });
  return found;
}

/** Violations of every core Markdown file: Map of "file\0key" to { file, key, count, line }. */
export function lanePurity(repo) {
  const out = new Map();
  for (const f of repo.files) {
    if (!f.endsWith('.md') || CONFIG.excludeDirs.some((d) => f.startsWith(`${d}/`))) continue;
    const text = repo.read(f);
    if (laneOf(f, text) !== 'core') continue;
    for (const [key, e] of scanFile(repo, f, text)) out.set(`${f}\u0000${key}`, { file: f, key, ...e });
  }
  return out;
}

/** Rule 14: lane purity. Every violation in core text is an error; there is no allowance list. */
export function checkLanePurity(repo) {
  for (const { file, key, count, line } of lanePurity(repo).values()) {
    repo.add('error', file, line, `core text has ${count} "${key}": move it to the host adapter or a host-lane section`);
  }
}

/** First 8 hex digits of the SHA-256 of a section's normalised text (heading line included). */
export function sectionHash(text, anchor) {
  const lines = body(text).split('\n');
  const spans = [];
  let fence = null;
  let start = -1;
  let level = 0;
  const counts = new Map();
  for (let i = 0; i < lines.length; i++) {
    const fm = FENCE_RE.exec(lines[i]);
    if (fence) { if (fm && fm[1][0] === fence[0] && fm[1].length >= fence.length) fence = null; if (start >= 0) spans.push(lines[i]); continue; }
    if (fm) { fence = fm[1]; if (start >= 0) spans.push(lines[i]); continue; }
    const h = HEADING_RE.exec(lines[i]);
    if (h) {
      if (start >= 0 && h[1].length <= level) break;
      const base = slugify(h[2]);
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      if (start < 0 && (n === 0 ? base : `${base}-${n}`) === anchor) { start = i; level = h[1].length; }
    }
    if (start >= 0) spans.push(lines[i]);
  }
  if (start < 0) return null;
  return createHash('sha256').update(normalizeRule(spans.join('\n'))).digest('hex').slice(0, 8);
}

/** Rule 15: floor markers of the Lane B entry hold the current hash of their owner section. */
export function checkFloorMarkers(repo, { active = CONFIG.lanes.floorMarkersActive } = {}) {
  const entry = CONFIG.lanes.floorEntry;
  if (!active || !repo.has(entry)) return;
  repo.read(entry).split('\n').forEach((line, i) => {
    for (const m of line.matchAll(/<!--\s*floor:\s*(\S+?)#(\S+)\s+([0-9a-f]{8})\s*-->/g)) {
      const [, path, anchor, sha] = m;
      const owner = path === entry ? null : (repo.has(path) ? repo.read(path) : null);
      const now = owner === null ? null : sectionHash(owner, anchor);
      if (now === null) repo.add('error', entry, i + 1, `floor line ${i + 1} names ${path}#${anchor}, which does not exist`);
      else if (now !== sha) repo.add('error', entry, i + 1, `floor line ${i + 1} restates ${path}#${anchor}, which changed; review the line, then update the hash to ${now}`);
    }
  });
}

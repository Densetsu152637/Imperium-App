// Splits one owner message that lists several requests into one text per request. In doubt it returns null and the
// message stays one item. Splitting never drops the owner's words. The rules are in hooks/request-queue.md, "One item per request".
import { asksForWork, kindOf, oneLine, redactLong } from './text.mjs';

export const MAX_PARTS = 30;
export const PART_MAX = 300;
const SCAN_CAP = 32 * 1024;
const LABEL_WORDS = 8;
const REST_CAP = 64 * 1024;
const HEADING_MAX = 100;

const BULLET = /^([ \t]*)(?:[-*+\u2022\u25e6\u2023]|(\d{1,3})[.)])[ \t]+(\S.*)$/;
const RULE = /^[ \t]*([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const QUOTE = /^ {0,3}>/;
const FENCE = /^ {0,3}(?:`{3,}|~{3,})/;
// A lead-in that says the list is one task, a set of choices, answers, examples or somebody else's words. A word that may
// also name a thing ("options menu", "examples page") counts only in the phrasing that announces such a list.
const NOT_REQUESTS = new RegExp([
  String.raw`\b(?:do (?:this|that|it)|in (?:this|that) order|how to|as follows|for example|such as|should (?:we|i)|we (?:could|can)|said|says|wrote|replied)\b`,
  String.raw`\b(?:steps?|options?|alternatives?|examples?|answers?|reasons?|output|printed|shows?|showed|reported|repro(?:duction)?)\s*(?::|$)`,
  String.raw`\b(?:steps? to|to reproduce|what happen(?:s|ed)|(?:steps?|options?|alternatives?|reasons?) (?:are|is|why|would be|below)|(?:two|three|a few|couple of|your) options|my answers|to your questions)\b`,
  String.raw`\b(?:(?:pick|choose) (?:one|between|from|either)|which (?:one|of these|of the|do you|would you)|either (?:one|of))\b`,
  String.raw`\b(?:one of (?:these|those|the following)|pick|choose|because)\s*(?::|$)`,
  String.raw`\be\.g\.`,
].join('|'), 'i');
// A lead-in that forbids the list or calls it finished. "These don't work" reports a fault and does not count.
const FORBIDDEN = /\b(?:(?:do not|don['\u2019]?t|never|(?:must|should|shall|may)(?: not|n['\u2019]t)|not to)(?!\s+(?:work|load|open|show|save|appear|respond|render|fit|look|start(?!\s+(?:on|any|these|those|this|the)\b)|forget|hesitate)\b)|under no|avoid(?:ing)?|no action|no need to|already (?:done|fixed|handled)|leave\b[^.!?:]*\b(?:alone|as (?:it is|they are|is)))\b/i;
// Words of a lead-in that announces the list: the numbered check below does not apply under one.
const ANNOUNCES = /\b(?:these|those|this|the following|a (?:few|couple)|some|several|things|points|items|issues|list|changes|bugs|requests)\b/i;
// A line made only of these words announces the list and asks for nothing more.
const FILLER = new Set(('a address also an and are at bugs can changes could do few fix following for have here\'s here handle i implement is issues it ' +
  'items list look me my need next notes now of our please pls points requests several some the them there these things this those to todo todos want we you').split(' '));
const LATER_STEP = /^(?:(?:and )?then\b|after (?:that|this)\b|afterwards\b|finally\b|lastly\b)/i;
// An answer word counts only as the whole point or before punctuation: "no dark mode" and "OK button" report faults.
const ANSWER = /^(?:(?:(?:yes|yeah|yep|no|nope|ok|okay|sure|agreed|correct|both|neither|maybe|option \w+|the (?:first|second|third|former|latter)(?: one)?)(?=$|\s*[,.;:!?)]|\s+[-\u2013\u2014]\s))|[a-z][.)]?$)/i;
// A sentence about us or a thing states a fact or gives an answer, unless it says what is wrong or wanted.
const STATEMENT = /^(?:we|i|it|they|the|this|that|he|she|there|our|my)\b/i;
const WANTED = /\?|\b(?:should|must|need|want|broken|wrong|missing|fails?|crash(?:es)?|cannot|can't|doesn't|does not|don't|isn't|is not|too (?:big|small|slow|long|wide|narrow))\b/i;

// A sentence before a list that begins with an order not to do, or not yet to do, may reach past it: nothing is split.
const HELD_BACK = new RegExp(String.raw`(?:^|[.!?;:\n\u2013\u2014]|\s-)[\s*_#]*(?:(?:please|for now|but|and|so)\b,?\s*)*` +
  String.raw`(?:do not|don['\u2019]?t|never|no(?:\s+[^\s.!?;:]+){0,5}?\s+yet|not (?:yet|now)|hold off|wait (?:with|until)|postpone|` +
  String.raw`leave\b[^.!?;:]*?\b(?:alone|for later|for now)|skip|ignore|stop)\b`, 'i');
// Below a blank line, lower case or a sentence about a thing that says what is wanted goes on with the point above.
const goesOn = (line) => /^\p{Ll}/u.test(line) || (STATEMENT.test(line) && (WANTED.test(line) || /[.!]$/.test(line)));

const indentOf = (space) => space.replace(/\t/g, '    ').length;
const words = (text) => text.split(/\s+/).filter(Boolean).length;
const bare = (heading) => heading.replace(/^#{1,6}[ \t]+/, '').replace(/\*\*|__/g, '').replace(/[ \t]*:[ \t]*$/, '').trim();
const looksLikeHeading = (line) => /^(?:#{1,6}[ \t]+\S|(?:\*\*|__)[^*_]+(?:\*\*|__):?$)/.test(line) || line.endsWith(':');
const isBare = (text) => (bare(text).toLowerCase().match(/[\p{L}\p{N}']+/gu) ?? []).every((w) => FILLER.has(w));

/** Segments in message order: { para: [lines] } or { lead: [lines], tight, points: [{ indent, numbered, text: [] }] }. */
function segments(entries) {
  const lines = entries.map((e) => ({ line: e.line.replace(/\s+$/, ''), skip: e.literal || QUOTE.test(e.line) }));
  const found = [];
  let para = null;
  let list = null;
  let gap = false;
  const nextIsBullet = (from) => {
    const next = lines.slice(from + 1).find((l) => l.skip || l.line.trim());
    return Boolean(next) && !next.skip && BULLET.test(next.line) && !RULE.test(next.line);
  };
  // Whether the list goes on after the paragraph that starts here.
  const listResumes = (from) => {
    let end = from;
    while (lines[end + 1] && !lines[end + 1].skip && lines[end + 1].line.trim() && !BULLET.test(lines[end + 1].line)) end++;
    return nextIsBullet(end);
  };
  for (let i = 0; i < lines.length; i++) {
    const { line, skip } = lines[i];
    if (skip || !line.trim() || RULE.test(line)) {
      gap = true;
      para = null;
      if (skip && list) list.open = false;
      continue;
    }
    const bullet = BULLET.exec(line);
    if (bullet) {
      const [, space, number, text] = bullet;
      const indent = indentOf(space);
      if (!list) {
        // Four or more spaces after a blank line is a code block, such as pasted output.
        if (indent >= 4 && gap) {
          (para ??= found[found.push({ para: [] }) - 1]).para.push(line.trim());
          continue;
        }
        // The paragraph right before the list leads it in, with or without a colon.
        const lead = found.at(-1)?.para ? found.pop().para : [];
        list = { lead, tight: !gap, points: [], base: indent, open: true };
        found.push(list);
        para = null;
      }
      const last = list.points.at(-1);
      if (last && indent >= list.base + 2) last.text.push(`- ${text}`);
      else {
        list.base = Math.min(list.base, indent);
        list.points.push({ indent, numbered: Boolean(number), text: [text] });
      }
      list.open = true;
      gap = false;
      continue;
    }
    const indent = indentOf(/^[ \t]*/.exec(line)[0]);
    const own = line.trim();
    if (list) {
      const point = list.points.at(-1);
      const heading = looksLikeHeading(own) && nextIsBullet(i);
      // An indented line belongs to its point; an unindented one right after it and not as a new request, or between
      // two points when it reads as the rest of the first.
      const rest = !gap ? /^[a-z(]/.test(own) || !asksForWork(own)
        : goesOn(own) && !looksLikeHeading(own) && !HELD_BACK.test(own) && listResumes(i);
      if (!heading && (indent > point.indent || (list.open && rest))) {
        point.text.push(own);
        gap = false;
        continue;
      }
      list = null;
    }
    (para ??= found[found.push({ para: [] }) - 1]).para.push(own);
    gap = false;
  }
  return found;
}

/** What the paragraph before a list adds: the heading its points begin with, and text that is a request of its own. */
function leadIn({ lead, tight }) {
  if (!lead.length) return { heading: '', own: '' };
  const before = lead.slice(0, -1);
  const sentences = lead.at(-1).split(/(?<=[.!?])\s+/);
  const last = sentences.pop();
  const own = [...before, ...sentences].join(' ');
  if (isBare(last)) return { heading: '', own };
  const label = bare(last);
  // A lead-in ending in a colon is the start of every point, however long: a bare point would lose what was asked.
  if (/:(?:\*\*|__)?$/.test(last)) return { heading: label, own };
  // Without a colon, only a short line of its own above the list is a heading: right above it, or a whole paragraph
  // that asks for nothing.
  const apart = tight ? !before.length || /[.!?:]$/.test(before.at(-1)) : !before.length && !asksForWork(last);
  const alone = apart && !/[.!?,;]$/.test(last) && kindOf(last) !== 'courtesy';
  if (words(label) <= LABEL_WORDS && (looksLikeHeading(last) || alone)) return { heading: label, own };
  return { heading: '', own: `${own} ${label}`.trim() };
}

/** Whether a list is something other than a list of requests. */
function notRequests(list, heading) {
  const { lead, points } = list;
  const text = lead.join(' ');
  const announces = ANNOUNCES.test(lead.at(-1) ?? '');
  if (FORBIDDEN.test(text) || NOT_REQUESTS.test(text) || (/\?:?$/.test(text) && !announces)) return true;
  const heads = points.map((p) => p.text[0]);
  if (heads.some((h) => LATER_STEP.test(h))) return true;
  // Short points count as answers only in a bare numbered list; under a heading they are requests.
  const terse = points[0].numbered && !heading && !announces;
  const answers = heads.filter((h) => ANSWER.test(h) || (terse && words(h) <= 2 && !asksForWork(h)));
  if (answers.length * 2 >= heads.length) return true;
  // Numbers also count steps, answers and facts, so most of them must ask for something, unless they are short names
  // of things under a heading.
  if (heading && heads.every((h) => words(h) <= LABEL_WORDS && !STATEMENT.test(h))) return false;
  return points[0].numbered && !announces && heads.filter((h) => asksForWork(h) && (!STATEMENT.test(h) || WANTED.test(h))).length * 2 < heads.length;
}

const PLAIN_INTRO = /^(?:(?:a few|some|several) )?(?:improvements|changes|requests):\s*$/i;
const SECTION = /^[\p{L}\p{N}][\p{L}\p{N} &/-]*:$/u;
const DIAGNOSTIC = /^(?:unpacking .+: failed to unpack\b|allow run .+\?$)/i;

const PURPOSE = /\bso they (?:do not|don['\u2019]?t) get (?:lost|wasted)\b/gi;

// A purpose clause about keeping the requests is not an instruction to withhold them.
function vetoesPlainList({ para }) {
  const lead = para.join(' ');
  return FORBIDDEN.test(lead.replace(PURPOSE, '')) || NOT_REQUESTS.test(lead);
}

// Without markers, require an explicit announcement and multiple labelled sections. Leave mixed or
// ambiguous formats to the ordinary parser so that prose, examples and literal blocks stay together.
function plainSections(entries) {
  const start = entries.findIndex((e) => !e.literal && PLAIN_INTRO.test(e.line));
  if (start < 0) return null;
  const before = entries.slice(0, start);
  if (before.some((e) => e.literal || QUOTE.test(e.line) || BULLET.test(e.line) || NOT_REQUESTS.test(e.line))) return null;
  const preamble = segments(before);
  if (preamble.some(vetoesPlainList)) return null;
  const lines = entries.slice(start + 1).filter((e) => e.literal || e.line.trim());
  if (lines.some((e) => e.literal || QUOTE.test(e.line) || BULLET.test(e.line) || RULE.test(e.line))) return null;
  const lists = [];
  for (const [index, { line }] of lines.entries()) {
    const text = line.trimEnd();
    // A diagnostic can explain a request, but cannot override a veto in its label.
    if (text.endsWith(':') && (FORBIDDEN.test(text) || NOT_REQUESTS.test(text))) return null;
    const introducesDetail = DIAGNOSTIC.test(lines[index + 1]?.line.trim() ?? '');
    const list = lists.at(-1);
    if (!introducesDetail && SECTION.test(text) && words(text) <= LABEL_WORDS && !WANTED.test(text)) {
      lists.push({ lead: [text], tight: true, points: [] });
      continue;
    }
    if (!list || HELD_BACK.test(text)) return null;
    if (/^\s/.test(text) || DIAGNOSTIC.test(text)) {
      const point = list.points.at(-1);
      if (!point) return null;
      point.text.push(text.trim());
    } else {
      list.points.push({ numbered: false, text: [text] });
    }
  }
  if (lists.length < 2 || lists.some((list) => !list.points.length || notRequests(list, bare(list.lead[0])))) return null;
  return [...preamble, ...lists];
}

// Everything the owner wrote is kept, except thanks, an announcement and a heading that asks for nothing.
const worthKeeping = (text) => Boolean(text) && kindOf(text) !== 'courtesy' && !isBare(text) && !(/^#{1,6}[ \t]/.test(text) && !asksForWork(text));

const flat = (text) => text.replace(/\s+/g, ' ').trim();
const capped = (text) => {
  const safe = redactLong(text);
  return safe.length > REST_CAP ? `${safe.slice(0, REST_CAP)} [cut at ${REST_CAP / 1024} KB; read the message]` : safe;
};

/**
 * The separate requests of a message as texts, or null when it stays one item. `entries` are its lines, with `literal`
 * set inside pasted content and code blocks. The array's `rest` holds, per text, the full words it could not show
 * (cut, over the limit or past the scan cap) or null.
 */
export function splitRequests(entries) {
  const kept = [];
  let size = 0;
  for (const e of entries) {
    size += e.line.length + 1;
    if (size > SCAN_CAP) break;
    kept.push(e);
  }
  const first = kept.find((e) => !e.literal && e.line.trim());
  // A command keeps its arguments, and a code fence with no partner hides where the pasted text ends.
  if (!first || first.line.trim().startsWith('/') || kept.some((e) => !e.literal && FENCE.test(e.line))) return null;
  const found = plainSections(kept) ?? segments(kept);
  const lastList = found.findLastIndex((s) => s.points);
  if (found.slice(0, lastList + 1).some((s) => HELD_BACK.test((s.para ?? s.lead).join('\n')))) return null;
  const parts = [];
  let points = 0;
  for (const segment of found) {
    if (segment.para) {
      const text = segment.para.join(' ');
      if (worthKeeping(text)) parts.push({ full: text });
      continue;
    }
    const { heading, own } = leadIn(segment);
    // A list that is not one of requests is one item with its lead-in; the other lists still split.
    if (notRequests(segment, heading)) {
      parts.push({ full: [...segment.lead, ...segment.points.map((p) => `- ${p.text.join(' ')}`)].join(' ') });
      continue;
    }
    if (worthKeeping(own)) parts.push({ full: own });
    points += segment.points.length;
    const long = heading.length > HEADING_MAX;
    const shown = long ? oneLine(heading, HEADING_MAX) : heading;
    for (const point of segment.points) {
      const body = point.text.join(' ');
      parts.push(heading ? { full: `${heading}: ${body}`, short: `${shown}: ${body}`, long } : { full: body });
    }
  }
  if (points < 2) return null;
  const made = parts.map(({ full, short = full, long }) => ({ text: oneLine(short, PART_MAX), rest: long || flat(full).length > PART_MAX ? capped(flat(full)) : null }));
  const past = entries.slice(kept.length).filter((e) => !e.literal && !QUOTE.test(e.line)).map((e) => e.line).join('\n').trim();
  const cut = kept.length < entries.length ? [{ text: 'The message goes on past 32 KB and that rest is not split: read it in queue list for further requests', rest: past ? capped(past) : null }] : [];
  const room = MAX_PARTS - cut.length;
  if (made.length > room) {
    const over = parts.slice(room - 1).map((p) => flat(p.full));
    const named = over.map((t) => oneLine(t, 40)).join(' | ');
    made.splice(room - 1, Infinity, { text: oneLine(`${over.length} more requests over the limit of ${MAX_PARTS}, full text in queue list: ${named}`, PART_MAX), rest: capped(over.join('\n')) });
  }
  const all = [...made, ...cut];
  return Object.defineProperty(all.map((m) => m.text), 'rest', { value: all.map((m) => m.rest) });
}

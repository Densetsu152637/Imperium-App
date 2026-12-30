// Splits one owner message into the requests it holds. Inline replies arrive as one prompt, each part headed by a
// "<!-- reply N -->" line, with the quoted passage as "> " lines and the owner's answer below. Each reply is a request
// of its own, and its item keeps the quote, which alone says what the answer is about.
import { splitRequests } from './split.mjs';
import { digest, excerpt, kindOf, oneLine } from './text.mjs';

const MARKER = /^ {0,3}<!--[ \t]*reply(?:[ \t]+\d+)?[ \t]*-->[ \t]*$/;
const QUOTE = /^ {0,3}(?:>[ \t]?)+/;
const FENCE = /^ {0,3}(`{3,}|~{3,})/;
// Lengths: an item is cut to ITEM_MAX by shortening its quote; the answer is cut only where credentials are no longer
// searched for.
const ITEM_MAX = 160;
const QUOTE_MAX = 60;
const QUOTE_MIN = 30;
const ANSWER_MAX = 2048;
const CAP = 8 * 1024;
const THANKS = /^(?:(?:thanks?(?: you)?|ty|again|so much|a lot|very much)(?:[\s!.,:)]+|$))+$/i;

/**
 * The lines with a flag on those inside pasted content or a code block, where nothing is markup. Code blocks count only
 * when every fence pairs up: a stray fence would otherwise pair with a later one and swallow the replies between, so
 * with unbalanced fences the reply markers win.
 */
function scan(text) {
  const lines = text.split('\n').map((line) => ({ line, literal: false }));
  // The app writes pasted content at the start of a line; a quoted or passing mention of the tag opens nothing.
  const lastPasteEnd = lines.findLastIndex(({ line }) => line.includes('</pasted_content') && !QUOTE.test(line));
  let paste = false;
  lines.forEach((entry, i) => {
    if (!paste && !(/^[ \t]*<pasted_content[\s>]/.test(entry.line) && lastPasteEnd >= i)) return;
    entry.literal = true;
    paste = !entry.line.includes('</pasted_content');
  });
  const blocks = [];
  let open = null;
  let balanced = true;
  lines.forEach(({ line, literal }, i) => {
    const found = literal ? null : FENCE.exec(line);
    if (!found) return;
    const [all, run] = found;
    if (!open) open = { at: i, run };
    else if (run.startsWith(open.run)) {
      if (line.slice(all.length).trim()) balanced = false; // a second opener inside a block
      else {
        blocks.push([open.at, i]);
        open = null;
      }
    }
  });
  if (balanced && !open) {
    for (const [from, to] of blocks) for (let i = from; i <= to; i++) lines[i].literal = true;
  }
  return lines;
}

const isQuote = (entry) => !entry.literal && QUOTE.test(entry.line);
const joined = (entries) => entries.map((e) => e.line).join('\n').trim();
const uncommented = (text) => text.slice(0, CAP).replace(/<!--[\s\S]*?-->/g, '');

/** The item text of an answer to a quote: the answer first, so that whatever cuts it later cuts the quote. */
function quoted(answer, quote) {
  const own = uncommented(answer).replace(/<pasted_content[\s\S]*?<\/pasted_content[^>\n]*>/g, '');
  const said = oneLine(own.trim() ? own : answer, ANSWER_MAX);
  const about = uncommented(quote);
  if (!about.trim()) return said;
  const room = Math.min(QUOTE_MAX, Math.max(QUOTE_MIN, ITEM_MAX - said.length - 7));
  return `${said} (re "${oneLine(about, room)}")`;
}

/**
 * The kind of an answer to a quote. "great" below a proposal approves it, so of the courtesies only thanks stays one,
 * and not below a question.
 */
function answerKind(answer, quote) {
  const kind = kindOf(answer);
  return kind === 'courtesy' && (!THANKS.test(answer) || quote.includes('?')) ? 'request' : kind;
}

/** One block as a request, or null when the owner wrote nothing in it. `whole` keeps a block of quotes alone. */
function request(entries, whole) {
  const raw = joined(entries);
  const quote = entries.filter(isQuote).map((e) => e.line.replace(QUOTE, '')).join('\n');
  const answer = joined(entries.filter((e) => !isQuote(e)));
  if (!uncommented(answer).trim()) {
    return whole && raw ? { h: digest(raw), text: excerpt(raw), kind: kindOf(raw) } : null;
  }
  if (!quote.trim()) return { h: digest(raw), text: excerpt(raw), kind: kindOf(raw) };
  return { h: digest(raw), text: quoted(answer, quote), kind: answerKind(answer, quote) };
}

/**
 * The requests of an owner message: [{ h, text, kind, parts? }]. Without reply markers it is one, with `parts` when it
 * lists several requests (split.mjs). With them there is one per reply that has an answer, after one for the text before the first marker when that is more than a greeting.
 */
export function requestsOf(text) {
  if (!text) return [];
  const lines = scan(text);
  const marks = lines.flatMap((e, i) => (!e.literal && MARKER.test(e.line) ? [i] : []));
  if (!marks.length) {
    const whole = request(lines, true);
    const parts = whole && splitRequests(lines);
    return whole ? [parts ? { ...whole, parts } : whole] : [];
  }
  const before = request(lines.slice(0, marks[0]), false);
  const replies = marks.map((at, n) => request(lines.slice(at + 1, marks[n + 1] ?? lines.length), false));
  return [before?.kind === 'courtesy' ? null : before, ...replies].filter(Boolean);
}

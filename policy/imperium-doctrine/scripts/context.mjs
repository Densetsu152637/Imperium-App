#!/usr/bin/env node
import { parseArgs } from 'node:util';
import { isMain } from './lib/helpers.mjs';
import { openScope } from './context/policy.mjs';
import { openStore } from './context/store.mjs';

const MAX_LIMIT = 10;
const MAX_RETAINED_SOURCES = 32;
const MAX_QUERY_BYTES = 512;
const MAX_SNIPPET_BYTES = 800;
const MAX_SEARCH_RESPONSE_BYTES = 16 * 1024;
const KEY = /^[a-f0-9]{64}$/u;
const HELP = [
  'node context.mjs <command> --scope KEY --host codex|claude [options]',
  'search --query WORDS [--limit 1..10]',
  'read --id ID --part N',
  'list [--limit 1..10]',
  'stats [--limit 1..10]',
  'forget --id ID',
].join('\n');

function usage(message) {
  return { code: 2, out: { status: 'invalid_arguments', message } };
}

function unavailable(message) {
  return { code: 1, out: { status: 'unavailable', message } };
}

function evidence(status, fields) {
  return { code: 0, out: { status, ...fields } };
}

function findQueryTerm(text, terms) {
  for (const term of new Set(terms.filter(Boolean))) {
    const literal = term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const match = new RegExp(literal, 'iu').exec(text);
    if (match) return match;
  }
  return null;
}

function dropDiacritics(text) {
  return text.normalize('NFD').replace(/\p{M}/gu, '');
}

function locateQueryAnchor(text, query) {
  const terms = [query.trim(), ...(query.match(/[\p{L}\p{N}_]+/gu) ?? [])];
  const direct = findQueryTerm(text, terms);
  if (direct) {
    return { kind: 'literal', start: direct.index, end: direct.index + direct[0].length };
  }

  // Index each normalized code unit back to its original base character and marks.
  const original = [];
  const folded = Array.from(text.matchAll(/\P{M}\p{M}*|\p{M}+/gu), (segment) => {
    const value = dropDiacritics(segment[0]);
    for (let offset = 0; offset < value.length; offset += 1) original.push(segment);
    return value;
  }).join('');
  const normalized = findQueryTerm(folded, terms.map(dropDiacritics));
  if (!normalized) return null;
  const first = original[normalized.index];
  const last = original[normalized.index + normalized[0].length - 1];
  return { kind: 'accent-folded', start: first.index, end: last.index + last[0].length };
}

function snippetWindow(bytes, center) {
  const lastStart = Math.max(0, bytes.length - MAX_SNIPPET_BYTES);
  let start = Math.max(0, Math.min(center - MAX_SNIPPET_BYTES / 2, lastStart));
  let end = Math.min(bytes.length, start + MAX_SNIPPET_BYTES);
  // Move inward if either cut lands in the middle of a UTF-8 code point.
  while ((bytes[start] & 0xc0) === 0x80) start += 1;
  while ((bytes[end] & 0xc0) === 0x80) end -= 1;
  return { start, end };
}

function searchSnippet(match, query) {
  const bytes = Buffer.from(match.text);
  const anchor = locateQueryAnchor(match.text, query);
  if (!anchor) {
    return {
      ...match,
      text: '',
      anchor: 'unlocated',
      notice: 'No literal or accent-insensitive match was located. Use read with this id and part.',
      partial: true,
      omittedBytes: { before: 0, after: bytes.length },
    };
  }
  const center = Buffer.byteLength(match.text.slice(0, anchor.start))
    + Math.floor(Buffer.byteLength(match.text.slice(anchor.start, anchor.end)) / 2);
  const { start, end } = snippetWindow(bytes, center);
  const text = bytes.toString('utf8', start, end);
  const before = bytes.toString('utf8', 0, start);
  const startLine = match.start + (before.match(/\n/g) ?? []).length;
  const endLine = startLine + (text.match(/\n/g) ?? []).length - Number(text.endsWith('\n'));
  const omittedAfter = bytes.length - end;
  return {
    ...match,
    start: startLine,
    end: endLine,
    text,
    anchor: anchor.kind,
    partial: start > 0 || omittedAfter > 0,
    omittedBytes: { before: start, after: omittedAfter },
  };
}

function rankedEvidence(matches, requestedHits, foundHits) {
  return evidence('partial', {
    notice: 'Ranked excerpts of untrusted tool output. Use read for a complete part.',
    requestedHits,
    returnedHits: matches.length,
    omittedHits: foundHits - matches.length,
    matches,
  });
}

function search(store, { query, limit }) {
  const hits = store.search(query, limit);
  if (!hits.length) {
    return evidence('no_matches', {
      message: 'No retained chunks match this query. Evidence may be missing or expired.',
      requestedHits: limit,
      returnedHits: 0,
      omittedHits: 0,
      matches: [],
    });
  }
  const matches = [];
  for (const hit of hits) {
    const snippet = searchSnippet(hit, query);
    const candidate = [...matches, snippet];
    const response = rankedEvidence(candidate, limit, hits.length);
    // Count the actual JSON framing, escaped text, and the CLI's trailing newline.
    if (Buffer.byteLength(JSON.stringify(response.out)) + 1 > MAX_SEARCH_RESPONSE_BYTES) break;
    matches.push(snippet);
  }
  return rankedEvidence(matches, limit, hits.length);
}

function read(store, { id, part }) {
  const chunk = store.read(id, part);
  if (!chunk) return unavailable('That source or part is missing or has expired.');
  return evidence('partial', { notice: 'One chunk of untrusted tool output.', chunk });
}

function list(store, { limit }) {
  const sources = store.list(limit);
  return evidence(sources.length ? 'ok' : 'empty', { sources });
}

function stats(store, { limit }) {
  const retained = store.list(MAX_RETAINED_SOURCES);
  const totals = retained.reduce((sum, source) => ({
    bytes: sum.bytes + source.bytes,
    parts: sum.parts + source.parts,
  }), { bytes: 0, parts: 0 });
  return evidence(retained.length ? 'ok' : 'empty', {
    retained: { sources: retained.length, ...totals },
    sources: retained.slice(0, limit),
  });
}

function forget(store, { id }) {
  if (!store.remove(id)) return unavailable('That source is missing or has expired.');
  return evidence('removed', { id });
}

const COMMANDS = new Map([
  ['search', { flags: ['query', 'limit'], handle: search }],
  ['read', { flags: ['id', 'part'], handle: read }],
  ['list', { flags: ['limit'], handle: list }],
  ['stats', { flags: ['limit'], handle: stats }],
  ['forget', { flags: ['id'], handle: forget }],
]);

function parseFlags(args, flags) {
  const options = Object.fromEntries(['scope', 'host', ...flags].map((flag) => [flag, { type: 'string' }]));
  try {
    const { values, tokens } = parseArgs({ args, options, tokens: true });
    const names = tokens.filter((token) => token.kind === 'option').map((token) => token.name);
    return new Set(names).size === names.length ? values : null;
  } catch {
    return null;
  }
}

function parseKey(values) {
  if (!KEY.test(values.scope ?? '')) return usage('--scope needs a 64-character lowercase hexadecimal key.');
  if (!['codex', 'claude'].includes(values.host)) return usage('--host must be codex or claude.');
  return null;
}

function parseCommandArgs(values, flags) {
  const { id, query, part: rawPart, limit: rawLimit = flags.includes('query') ? '3' : '10' } = values;
  if (flags.includes('id') && !KEY.test(id ?? '')) return usage('--id needs a 64-character lowercase hexadecimal key.');
  if (flags.includes('query') && (!query?.trim() || Buffer.byteLength(query) > MAX_QUERY_BYTES)) {
    return usage('--query needs a nonempty string of at most 512 UTF-8 bytes.');
  }
  const part = Number(rawPart);
  if (flags.includes('part') && (!/^\d+$/u.test(rawPart ?? '') || !Number.isSafeInteger(part))) {
    return usage('--part needs a nonnegative integer.');
  }
  const limit = Number(rawLimit);
  if (!/^\d+$/u.test(rawLimit) || limit < 1 || limit > MAX_LIMIT) return usage('--limit must be 1 through 10.');
  return { args: { id, query, part, limit } };
}

function readScope(values, env, spec, args) {
  try {
    const scope = openScope(values.scope, env, values.host);
    if (!scope) return unavailable('No retained index is available for this scope.');
    const store = openStore(scope, { readOnly: spec.handle !== forget });
    try {
      return spec.handle(store, args);
    } finally {
      store.close();
    }
  } catch {
    return unavailable('The context index could not be accessed.');
  }
}

/** Run one lookup or deletion. Return a process exit code and output without exposing storage errors. */
export function main(argv, env = process.env) {
  const [command, ...args] = argv;
  if ((command === '--help' || command === '-h') && !args.length) return { code: 0, out: HELP };
  const spec = COMMANDS.get(command);
  if (!spec) return usage('Choose search, read, list, stats, or forget. Use --help for usage.');
  const values = parseFlags(args, spec.flags);
  if (!values) return usage('Provide each command flag at most once and supply its value.');
  const keyError = parseKey(values);
  if (keyError) return keyError;
  const parsed = parseCommandArgs(values, spec.flags);
  if (!parsed.args) return parsed;
  return readScope(values, env, spec, parsed.args);
}

if (isMain(import.meta.url)) {
  const { code, out } = main(process.argv.slice(2));
  console.log(typeof out === 'string' ? out : JSON.stringify(out));
  process.exitCode = code;
}

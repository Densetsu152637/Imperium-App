#!/usr/bin/env node
import { parseArgs } from 'node:util';
import { isMain, tryCatch } from '../lib/helpers.mjs';
import { openScope } from './policy.mjs';
import { openStore } from './store.mjs';

const MAX_SOURCE_BYTES = 4 * 1024 * 1024;
const MAX_OUTPUT_BYTES = 16 * 1024;
const MAX_FIELD_BYTES = 128;
const MAX_CONTAINS_BYTES = 512;
const MAX_ID_BYTES = 128;
const LOCATOR = /^[0-9a-f]{64}$/u;
const SCALAR_ID = /^[\p{L}\p{N}_.:-]+$/u;
const USAGE = 'Use --host codex|claude --scope KEY --id ID --field FIELD [--contains TEXT].';

function invalidArguments() {
  return { code: 2, out: { status: 'invalid_arguments', message: USAGE } };
}

function unavailable(message) {
  return { code: 1, out: { status: 'unavailable', message } };
}

function parseOptions(argv) {
  const parsed = tryCatch(() => parseArgs({
    args: argv,
    options: {
      host: { type: 'string' },
      scope: { type: 'string' },
      id: { type: 'string' },
      field: { type: 'string' },
      contains: { type: 'string' },
    },
    tokens: true,
  }));
  if (!parsed.ok) return null;

  const { values, tokens } = parsed.value;
  const names = tokens.map((token) => token.name);
  if (new Set(names).size !== names.length) return null;
  if (!['codex', 'claude'].includes(values.host)) return null;
  if (!LOCATOR.test(values.scope ?? '') || !LOCATOR.test(values.id ?? '')) return null;
  if (!values.field?.trim() || Buffer.byteLength(values.field) > MAX_FIELD_BYTES) return null;
  if (Buffer.byteLength(values.contains ?? '') > MAX_CONTAINS_BYTES) return null;
  return values;
}

function readRetained(store, id) {
  const source = store.list().find((entry) => entry.id === id);
  if (!source) return unavailable('The source is missing or expired.');
  if (source.bytes > MAX_SOURCE_BYTES) return unavailable('The source exceeds the 4 MiB limit.');

  const parts = [];
  let bytes = 0;
  for (let part = 0; part < source.parts; part++) {
    const chunk = store.read(id, part);
    if (!chunk || chunk.id !== id || chunk.part !== part || !chunk.text) {
      return unavailable('The source is incomplete or no longer retained.');
    }
    bytes += Buffer.byteLength(chunk.text);
    if (bytes > source.bytes) return unavailable('The retained byte count does not match.');
    parts.push(chunk.text);
  }
  if (bytes !== source.bytes) return unavailable('The retained byte count does not match.');

  return { text: parts.join(''), source: { id, bytes, parts: source.parts } };
}

function fieldValue(row, field) {
  if (row === null || typeof row !== 'object' || Array.isArray(row) || !Object.hasOwn(row, field)) {
    return undefined;
  }
  return row[field];
}

function scalarId(row) {
  const id = fieldValue(row, 'id');
  if (id === null || typeof id === 'boolean') return id;
  if (Number.isSafeInteger(id) || (Number.isFinite(id) && !Number.isInteger(id))) return id;
  // Only emit short identifier strings. Arbitrary stored prose must stay in the index.
  if (typeof id === 'string' && Buffer.byteLength(id) <= MAX_ID_BYTES && SCALAR_ID.test(id)) return id;
  return undefined;
}

function countCodePoints(value) {
  let count = 0;
  for (let offset = 0; offset < value.length; count++) {
    offset += value.codePointAt(offset) > 0xffff ? 2 : 1;
  }
  return count;
}

function summarize(rows, { field, contains }) {
  let missing = 0;
  let matching = 0;
  let longest = null;
  for (const [index, row] of rows.entries()) {
    const value = fieldValue(row, field);
    if (typeof value !== 'string') {
      missing++;
      continue;
    }
    if (contains !== undefined && value.includes(contains)) matching++;
    const codePoints = countCodePoints(value);
    if (!longest || codePoints > longest.codePoints) {
      longest = { index, id: scalarId(row), codePoints };
    }
  }
  return { rows: rows.length, matching: contains === undefined ? null : matching, missing, longest };
}

function aggregate(store, options) {
  const retained = readRetained(store, options.id);
  if (!retained.source) return retained;
  const parsed = tryCatch(() => JSON.parse(retained.text));
  if (!parsed.ok || !Array.isArray(parsed.value)) {
    return { code: 1, out: { status: 'invalid_json_array', message: 'The exact retained source must be a JSON array.' } };
  }
  return { code: 0, out: { status: 'ok', ...summarize(parsed.value, options), source: retained.source } };
}

/** Reduce one retained JSON array read-only. Return an exit code and a summary without stored field values. */
export function main(argv, env = process.env) {
  const options = parseOptions(argv);
  if (!options) return invalidArguments();

  const result = tryCatch(() => {
    const scope = openScope(options.scope, env, options.host);
    if (!scope) return unavailable('No retained index is available for this scope.');
    const store = openStore(scope, { readOnly: true });
    try {
      return aggregate(store, options);
    } finally {
      store.close();
    }
  });
  return result.ok ? result.value : unavailable('The context index could not be accessed.');
}

if (isMain(import.meta.url)) {
  const { code, out } = main(process.argv.slice(2));
  const line = JSON.stringify(out) + '\n';
  if (Buffer.byteLength(line) > MAX_OUTPUT_BYTES) {
    process.stdout.write('{"status":"unavailable","message":"Summary exceeds the 16 KiB limit."}\n');
    process.exitCode = 1;
  } else {
    process.stdout.write(line);
    process.exitCode = code;
  }
}

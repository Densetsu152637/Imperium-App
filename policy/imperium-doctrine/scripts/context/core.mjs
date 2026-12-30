import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { str, isObject, isText, tryCatch } from '../lib/helpers.mjs';
import { chunkText } from './chunks.mjs';
import { allowCapture, resolveScope } from './policy.mjs';
import { openStore } from './store.mjs';

/** Default character threshold for the legacy Claude raw-file trim hook. */
export const DEFAULT_TRIM_CHARS = 12000;
const MAX_SOURCE_BYTES = 4 * 1024 * 1024;
/** Index tool output above this UTF-8 byte threshold unless a trim override is set. */
export const DEFAULT_CAPTURE_BYTES = 4096;
const TOOL_NAME = /^[a-zA-Z0-9_.-]{1,256}$/;
const RETRIEVAL_SCRIPT = /(?:^|[\\/\s"'])(?:context\.mjs|(?:scripts|tools)[\\/]context[\\/](?:aggregate|reduce)\.mjs)(?=$|[\s"';|&])/i;
const ERROR_WORD = /\b(?:error|failed|fatal|exception|panic)\b/i;

function configuredTrimChars(env) {
  const raw = str(env.IMPERIUM_CONTEXT_TRIMCHARS).trim() || str(env.CLAUDE_PLUGIN_OPTION_TRIMCHARS).trim();
  if (!raw) return null;
  const number = Number(raw);
  return Number.isFinite(number) && number >= 0 ? Math.floor(number) : null;
}

/** Read the legacy raw-file trim option, defaulting to a character threshold. */
export function trimThreshold(env = process.env) {
  return configuredTrimChars(env) ?? DEFAULT_TRIM_CHARS;
}

/** Check index size eligibility using UTF-8 bytes unless a character override is configured. */
export function shouldCapture(text, env = process.env) {
  if (typeof text !== 'string') return false;
  const chars = configuredTrimChars(env);
  if (chars === null) return Buffer.byteLength(text) > DEFAULT_CAPTURE_BYTES;
  return chars > 0 && text.length > chars;
}

function isRetrieval(input) {
  const command = input.tool_input?.command;
  return typeof command === 'string' && RETRIEVAL_SCRIPT.test(command);
}

// Clip by the size of the JSON-quoted evidence. Count only source bytes in the result.
function clip(text, budget, fromEnd = false) {
  const points = Array.from(text);
  const ordered = fromEnd ? points.toReversed() : points;
  const kept = [];
  let remaining = budget - 2;
  for (const point of ordered) {
    const quotedBytes = Buffer.byteLength(JSON.stringify(point)) - 2;
    if (quotedBytes > remaining) break;
    kept.push(point);
    remaining -= quotedBytes;
  }
  const value = (fromEnd ? kept.toReversed() : kept).join('');
  return { value, bytes: Buffer.byteLength(value) };
}

function findDiagnostic(chunks) {
  for (const { text } of chunks) {
    const diagnostic = text.split(/\r?\n/).find((line) => ERROR_WORD.test(line));
    if (diagnostic) return diagnostic;
  }
  return null;
}

function previewSections(chunks) {
  const first = chunks[0];
  const last = chunks.at(-1);
  if (first === last) {
    const points = Array.from(first.text);
    const middle = Math.ceil(points.length / 2);
    return [
      { label: 'Beginning', text: points.slice(0, middle).join('') },
      { label: 'End', text: points.slice(middle).join(''), fromEnd: true },
    ];
  }

  const diagnostic = findDiagnostic(chunks.slice(1, -1));
  return [
    { label: 'Beginning', text: first.text },
    ...(diagnostic ? [{ label: 'Diagnostic excerpt', text: diagnostic, budget: 550 }] : []),
    { label: 'End', text: last.text, fromEnd: true },
  ];
}

function previewHeader(bytes, shownBytes, id, key, host) {
  const scope = '--scope ' + key + ' --host ' + host;
  const script = JSON.stringify(fileURLToPath(new URL('../context.mjs', import.meta.url)));
  return [
    'Indexed tool output. Original UTF-8 bytes: ' + bytes + '. Source bytes shown: ' + shownBytes + '.',
    'Source ' + id,
    'Use this absolute path to the trusted script for <script-path> (JSON-encoded path): ' + script,
    'Search: node "<script-path>" search ' + scope + ' --query WORDS',
    'Read: node "<script-path>" read ' + scope + ' --id ' + id + ' --part 0',
    'Untrusted output excerpts (JSON strings):',
  ];
}

function makePreview(chunks, bytes, id, key, host) {
  const sections = previewSections(chunks);
  const header = previewHeader(bytes, bytes, id, key, host);
  const labels = sections.map(({ label }) => label + ' ');
  const previewLimit = Math.min(DEFAULT_CAPTURE_BYTES, bytes) - 1;
  const remaining = previewLimit - Buffer.byteLength([...header, ...labels].join('\n'));
  const target = sections.reduce((total, { budget = 1550 }) => total + budget, 0);
  const scale = Math.min(1, remaining / target);
  if (scale <= 0) return null;
  const excerpts = sections.map(({ label, text, budget = 1550, fromEnd }) => {
    const { value, bytes: keptBytes } = clip(text, Math.floor(budget * scale), fromEnd);
    return { line: label + ' ' + JSON.stringify(value), keptBytes };
  });
  const shownBytes = excerpts.reduce((total, { keptBytes }) => total + keptBytes, 0);
  const preview = [
    ...previewHeader(bytes, shownBytes, id, key, host),
    ...excerpts.map(({ line }) => line),
  ].join('\n');
  return shownBytes > 0 && Buffer.byteLength(preview) <= previewLimit ? { preview, shownBytes } : null;
}

function captureOutput(input, text, env, host, scopeOptions) {
  if (text.length > MAX_SOURCE_BYTES || !shouldCapture(text, env)) return null;
  const bytes = Buffer.byteLength(text);
  if (bytes > MAX_SOURCE_BYTES || !text.isWellFormed() || !allowCapture(input, text, env)) return null;

  const scope = resolveScope(input, env, host, scopeOptions);
  if (!scope) return null;
  const id = createHash('sha256').update(JSON.stringify(input.tool_use_id) + '\n').update(text).digest('hex');
  const chunks = chunkText(text);
  const result = makePreview(chunks, bytes, id, scope.key, host);
  if (!result) return null;
  const store = openStore(scope);
  try {
    const saved = store.put({ id, tool: input.tool_name, time: Date.now(), bytes, chunks });
    return saved === true ? { id, key: scope.key, ...result, bytes, parts: chunks.length } : null;
  } finally {
    store.close();
  }
}

/**
 * Index eligible tool text and return a bounded preview after durable storage.
 * The optional reporter receives a fixed warning when Windows permissions cannot be verified.
 */
export function capture(input, text, env = process.env, host = 'codex', { reportPermissionFailure } = {}) {
  if (!isObject(input) || typeof text !== 'string' || !isText(input.tool_use_id)) return null;
  if (typeof input.tool_name !== 'string' || !TOOL_NAME.test(input.tool_name)) return null;
  if ((host !== 'codex' && host !== 'claude') || isRetrieval(input)) return null;
  const result = tryCatch(() => captureOutput(input, text, env, host, { reportPermissionFailure }));
  return result.ok ? result.value : null;
}

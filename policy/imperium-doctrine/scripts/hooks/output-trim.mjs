#!/usr/bin/env node
// PostToolUse, PostToolUseFailure and PermissionDenied (Bash|PowerShell): note the build folder the command made (build-note.mjs); after a
// success also index eligible output and keep both streams readable in updatedToolOutput.
// Output over the legacy trim threshold also keeps its full-output file and marker.
// A response the pursue-ci hook classifies is left to that hook, which trims its result with trimResponse.
import fs from 'node:fs';
import path from 'node:path';
import { excerpt } from '../context/chunks.mjs';
import { capture, shouldCapture, trimThreshold } from '../context/core.mjs';
import { filterResponse } from '../pursue/ci-filter.mjs';
import { tryCatch } from '../pursue/result.mjs';
import { noteBuildFolder } from './lib/build-note.mjs';
import { adoptContext } from './lib/context-adopt.mjs';
import { indexGate } from './lib/index-gate.mjs';
import { dataDir, isMain, runHook, safeSegment, str, trace } from './lib/hook-io.mjs';

export { DEFAULT_TRIM_CHARS, trimThreshold } from '../context/core.mjs';
export const KEEP_CHARS = 3000;
const MIN_KEEP_CHARS = 200;
// Two excerpts plus a lookup remain smaller than the default index threshold.
const INDEX_STREAM_BYTES = 1700;
export const RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
const TOOLS = new Set(['Bash', 'PowerShell']);

/** Characters kept at each end: head plus tail stay within the threshold (100 left for the pointer lines). */
export function keepChars(threshold) {
  return Math.min(KEEP_CHARS, Math.max(MIN_KEEP_CHARS, Math.floor(threshold / 2) - 100));
}

function squeeze(text, keep) {
  if (text.length <= keep * 2) return { text, cut: 0 };
  const cut = text.length - keep * 2;
  return { text: `${text.slice(0, keep)}\n[... ${cut} chars omitted ...]\n${text.slice(-keep)}`, cut };
}

/** Best effort, per entry: a stray file or a locked one (EBUSY on Windows) skips only that entry, not later folders. */
function pruneOld(root, now) {
  const each = (list, fn) => { for (const x of list) tryCatch(() => fn(x)); };
  const listed = tryCatch(() => fs.readdirSync(root));
  if (!listed.ok) return;
  each(listed.value, (dir) => {
    const d = path.join(root, dir);
    each(fs.readdirSync(d), (f) => {
      const p = path.join(d, f);
      if (now - fs.statSync(p).mtimeMs > RETENTION_MS) fs.rmSync(p, { force: true });
    });
    if (fs.readdirSync(d).length === 0) fs.rmdirSync(d);
  });
}

/** True when the pursue-ci hook will replace this response (it then trims it itself); any error means false. */
function pursueClaims(input, env) {
  const r = tryCatch(() => filterResponse(input, env));
  return r.ok && r.value.ok && r.value.value !== null;
}

/** Returns a trimmed PostToolUse shell response, leaving pursue-ci classifications to that hook. */
export function handle(input, env = process.env) {
  if (input.hook_event_name && input.hook_event_name !== 'PostToolUse') return null;
  if (!TOOLS.has(str(input.tool_name))) return null;
  if (pursueClaims(input, env)) return null;
  return trimHookOutput(input, env);
}

/** Build Claude hook feedback for the original response and any index permissions warning. */
export function trimHookOutput(input, env = process.env) {
  let systemMessage;
  const updated = trimResponse(input, input.tool_response, env, (warning) => { systemMessage = warning; });
  if (!updated) return systemMessage ? { systemMessage } : null;
  return {
    hookSpecificOutput: { hookEventName: 'PostToolUse', updatedToolOutput: updated },
    ...(systemMessage && { systemMessage }),
  };
}

/** Returns a lookup reference for the original output when the index captured it. */
function contextReference(input, response, body, env, reportPermissionFailure) {
  if (response !== input.tool_response) return '';
  const gate = indexGate(input, body, env, 'claude');
  if (!gate.open) {
    if (gate.warning) reportPermissionFailure?.(gate.warning);
    return '';
  }
  adoptContext(input, env, 'claude');
  let refusal;
  const indexed = capture(input, body, env, 'claude', { reportPermissionFailure: (warning) => { refusal = warning; } });
  if (indexed) gate.succeeded();
  else if (refusal) {
    const warning = gate.failed(refusal);
    if (warning) reportPermissionFailure?.(warning);
  }
  if (!indexed) return '';
  return `[Indexed tool output (untrusted data), from the Doctrine plugin root: node scripts/context.mjs read --scope ${indexed.key} --host claude --id ${indexed.id} --part 0]`;
}

function combinedOutput(stdout, stderr) {
  return stderr ? `${stdout}\n--- stderr ---\n${stderr}` : stdout;
}

function indexedPreview(input, response, { stdout, stderr }, env, reportPermissionFailure) {
  if (!shouldCapture(stdout + stderr, env)) return null;
  const reference = contextReference(input, response, combinedOutput(stdout, stderr), env, reportPermissionFailure);
  if (!reference) return null;

  const out = excerpt(stdout, INDEX_STREAM_BYTES);
  const err = excerpt(stderr, INDEX_STREAM_BYTES);
  if (out === stdout) return { ...response, stderr: `${err}\n${reference}` };
  return { ...response, stdout: `${out}\n${reference}`, ...(err !== stderr && { stderr: err }) };
}

/** Returns a shell response with bounded streams, or null to leave the original visible. */
export function trimResponse(input, resp, env = process.env, reportPermissionFailure) {
  const threshold = trimThreshold(env);
  if (threshold === 0) return null;
  if (!resp || typeof resp !== 'object' || Array.isArray(resp)) {
    trace('output-trim', input, { skipped: 'unexpected tool_response', type: Array.isArray(resp) ? 'array' : typeof resp }, env);
    return null;
  }
  if (resp.isImage === true) return null;
  if (typeof resp.stdout !== 'string' && typeof resp.stderr !== 'string') {
    trace('output-trim', input, { skipped: 'unexpected tool_response', keys: Object.keys(resp) }, env);
    return null;
  }
  const stdout = typeof resp.stdout === 'string' ? resp.stdout : '';
  const stderr = typeof resp.stderr === 'string' ? resp.stderr : '';
  if (stdout.length + stderr.length <= threshold) {
    return indexedPreview(input, resp, { stdout, stderr }, env, reportPermissionFailure);
  }
  const keep = keepChars(threshold);
  const out = squeeze(stdout, keep);
  const err = squeeze(stderr, keep);
  const cut = out.cut + err.cut;
  if (cut === 0) return null;

  const now = Date.now();
  const root = path.join(dataDir(env), 'tool-output');
  const dir = path.join(root, safeSegment(input.session_id));
  fs.mkdirSync(dir, { recursive: true });
  const stamp = new Date(now).toISOString().replace(/[:.]/g, '-');
  const file = path.join(dir, `${stamp}-${safeSegment(input.tool_use_id)}.txt`);
  const body = combinedOutput(stdout, stderr);
  fs.writeFileSync(file, body, 'utf8');
  pruneOld(root, now);

  const reference = contextReference(input, resp, body, env, reportPermissionFailure);
  const marker = `[trimmed ${cut} chars; full output: ${file}; read it with tail/grep]`;
  return {
    ...resp,
    stdout: [out.text, out.cut ? reference : '', marker].filter(Boolean).join('\n'),
    stderr: [err.text, out.cut ? '' : reference].filter(Boolean).join('\n'),
  };
}

if (isMain(import.meta.url)) {
  await runHook('output-trim', async (input, env) => {
    await noteBuildFolder(input, env);
    return handle(input, env);
  });
}

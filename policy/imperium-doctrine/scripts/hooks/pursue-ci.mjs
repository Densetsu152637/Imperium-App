#!/usr/bin/env node
// PostToolUse(Bash|PowerShell): applies the failure-signature register (skills/pursue/signatures.md) to a CI job log
// that root fetched (`gh run view ... --log` or `--log-failed`, `gh api .../logs`); subagents and other commands are
// left alone. Only a matched failure is replaced by a `classified: <label>` line; a match on an expired, unreadable or
// stale signature keeps its text under a `re-check:` line. The full original output is saved under
// ${CLAUDE_PLUGIN_DATA}/pursue/ci-output/<session_id>/ and named in a final marker line, then the result is trimmed
// like output-trim does (output-trim skips responses this hook classifies). Advisory only: it never denies, never
// blocks and never approves. On any error, an unreadable register or no match it prints nothing, so the model sees
// the raw output (fail open toward the model); if only saving fails, the raw output is trimmed and shown.
import fs from 'node:fs';
import path from 'node:path';
import { filterResponse } from '../pursue/ci-filter.mjs';
import { pursueDir, tryCatch } from '../pursue/result.mjs';
import { isMain, runHook, safeSegment, trace } from './lib/hook-io.mjs';
import { trimHookOutput, trimResponse } from './output-trim.mjs';

/** Save the unfiltered output; a Result of its path. */
function saveOriginal(input, env) {
  return tryCatch(() => {
    const dir = path.join(pursueDir(env), 'ci-output', safeSegment(input.session_id));
    fs.mkdirSync(dir, { recursive: true });
    const stamp = new Date().toISOString().replace(/[:.]/g, '-');
    const file = path.join(dir, `${stamp}-${safeSegment(input.tool_use_id)}.txt`);
    const r = input.tool_response;
    const body = typeof r.stderr === 'string' && r.stderr ? `${r.stdout ?? ''}\n--- stderr ---\n${r.stderr}` : String(r.stdout ?? '');
    fs.writeFileSync(file, body, 'utf8');
    return file;
  });
}

function markerLine(f, file) {
  const parts = [];
  if (f.classified.length) parts.push(`${f.classified.length} failure(s) classified (${[...new Set(f.classified.map((c) => c.id))].join(', ')})`);
  if (f.rechecks.length) parts.push(`${f.rechecks.length} signature match(es) need a re-check`);
  return `[pursue: ${parts.join('; ')}; unfiltered output: ${file}]`;
}

const toOutput = (resp) => ({ hookSpecificOutput: { hookEventName: 'PostToolUse', updatedToolOutput: resp } });

/** PostToolUse input: the updated tool output, or null (output unchanged). */
export function handle(input, env = process.env, deps = {}) {
  const f = tryCatch(() => filterResponse(input, env, deps));
  if (!f.ok || !f.value.ok) {
    trace('pursue-ci', input, { skipped: f.ok ? f.value.error : f.error }, env);
    return null;
  }
  if (f.value.value === null) return null;
  const found = f.value.value;
  const saved = saveOriginal(input, env);
  if (!saved.ok) {
    // Output-trim has deferred to this hook, so show the raw output trimmed rather than untrimmed.
    trace('pursue-ci', input, { skipped: `cannot save the unfiltered output: ${saved.error}` }, env);
    return trimHookOutput(input, env);
  }
  const marked = { ...found.resp, stdout: `${found.resp.stdout ?? ''}\n${markerLine(found, saved.value)}` };
  return toOutput(trimResponse(input, marked, env) ?? marked);
}

if (isMain(import.meta.url)) await runHook('pursue-ci', handle);

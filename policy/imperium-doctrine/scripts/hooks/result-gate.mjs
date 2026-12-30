#!/usr/bin/env node
// Structured result gate for workflow leaves (agent_type "doctrine:<profile>", or first prompt starts "Role: leaf;").
// Primary: PreToolUse(SubagentHandback). The expected hand-back is a pointer line (doctrine-ref/1) naming the leaf's
// result file in the session's report inbox; the gate checks that the file exists inside the inbox, holds a valid
// result block and agrees with the line, and denies a bad pointer up to POINTER_MAX_DENIALS times (fail closed: the
// reason tells the leaf how to fix it). After that it records the task as INVALID (a stub result file the rollup shows)
// and asks up to MARK_MAX_DENIALS more times for the line prefixed "INVALID ", so root sees the failure; a line that
// carries the marker passes at once and records the stub. A full inline report is checked as before; a valid one is saved to the inbox
// and denied once with the exact pointer line to resend, so root receives one line instead of the report.
// Fallback: SubagentStop validates last_assistant_message when no handback was recorded; blocks at most once.
// Open points (lib/open-points.mjs) are named once on every ending, StructuredOutput included.
// The inline prose cap is PROSE_CAP_CHARS; a result file may hold FILE_PROSE_CAP_CHARS.
// A leaf that answered through a forced output schema (StructuredOutput) is not asked for a block.
// A refused pointer that names its own task's current result file gets the exact line to send; nothing is written for it.
// Fails open on malformed input, unknown scope or a state or inbox write error.
import {
  isMain, isSubagent, preToolDecision, runHook, str,
} from './lib/hook-io.mjs';
import {
  answeredBySchema, captureLessons, gateReason, isWorkflowLeaf, loadSchema, logGateMiss, readState, resultExample, schemaId, validateResultText, writeState,
} from './lib/result-block.mjs';
import { handoverNotes, handoverReason } from './lib/handover.mjs';
import { openPointNote } from './lib/open-points.mjs';
import {
  checkPointer, correction, formatPointer, inboxDir, isMarkedInvalid, looksLikePointer, pointerReason, retireStub, saveReport, slashed,
  writeInvalidStub,
} from './lib/report-inbox.mjs';
import { handle as updateWriterRegistry } from './writer-cap.mjs';

export const MAX_BLOCKS = 1;
export const POINTER_MAX_DENIALS = 3;
export const MARK_MAX_DENIALS = 2;

const GIVE_UP = 'If you cannot produce a valid result file, hand back the full report inline instead (the gate saves it for you), or this line prefixed with "INVALID " so root sees the task failed.';

const deny = (text) => preToolDecision('deny', `DOCTRINE-DENY:result-gate: ${text}`);

function inlineReason(input, errors, env) {
  const hint = ` Preferred: write the report to your inbox ${slashed(inboxDir(input.session_id, env))}/<task-id>.r<N>.md and hand back the one-line pointer (leaf return rules).`;
  const id = schemaId(loadSchema(env));
  return gateReason(errors, id) + hint + resultExample(id);
}

/** The path of this agent's INVALID stub, or null (state.stub holds it once written). */
const stubPath = (state) => (typeof state.stub === 'string' && state.stub ? state.stub : null);

function newStub(input, message, errors, env) {
  const r = writeInvalidStub(input, message, errors, env);
  return r.ok ? r.value : null;
}

/** Let a pointer without a valid result file through, visibly: an INVALID stub in the inbox and a gate-miss entry. */
function giveUp(input, message, state, errors, env) {
  const stub = stubPath(state) ?? newStub(input, message, errors, env);
  writeState(input, { ...state, stub, handback: true, valid: false }, env);
  logGateMiss(input, 'pointer', errors, env);
  return null;
}

function handlePointer(input, message, env) {
  const state = readState(input, env);
  if (isMarkedInvalid(message)) return giveUp(input, message, state, ['the leaf marked its hand-back INVALID'], env);
  const c = checkPointer(input, message, env);
  if (c.ok) {
    // A pointer that passes after an INVALID stub was written supersedes it, so the stub no longer shadows the result.
    if (stubPath(state)) retireStub(stubPath(state), c.value.pointer.file);
    // What a successor would miss is asked for once; the resent report passes as it is.
    const notes = state.handoverNoted ? [] : handoverNotes(c.value.result, env);
    const points = state.pointsNoted ? '' : openPointNote(input, c.value.result, env);
    const noted = { ...state, stub: null, ...(notes.length ? { handoverNoted: true } : {}), ...(points ? { pointsNoted: true } : {}) };
    if ((notes.length || points) && writeState(input, noted, env)) return deny([notes.length ? handoverReason(notes) : '', points].filter(Boolean).join(' '));
    writeState(input, { ...state, stub: null, handback: true, valid: true }, env);
    return null;
  }
  const n = state.pointerDenials ?? 0;
  if (n >= POINTER_MAX_DENIALS + MARK_MAX_DENIALS) return giveUp(input, message, state, [c.error], env);
  const stub = stubPath(state) ?? (n >= POINTER_MAX_DENIALS ? newStub(input, message, [c.error], env) : null);
  if (!writeState(input, { ...state, stub, pointerDenials: n + 1 }, env)) return giveUp(input, message, { ...state, stub }, [c.error], env);
  if (n >= POINTER_MAX_DENIALS) {
    return deny(`Your pointer still fails (${c.error}), so the task is now recorded as INVALID in the inbox. Resend the full report inline, or the same line prefixed with "INVALID ".${correction(input, message, env)}${resultExample()}`);
  }
  const reason = pointerReason(c.error, inboxDir(input.session_id, env), correction(input, message, env));
  return deny(n + 1 === POINTER_MAX_DENIALS ? `${reason} ${GIVE_UP}` : reason);
}

/** The open-point note a result still needs, given once: empty when named before or the state cannot be written. */
function unnamedPoints(input, value, state, env) {
  if (state.pointsNoted) return '';
  const points = openPointNote(input, value, env);
  return points && writeState(input, { ...state, pointsNoted: true }, env) ? points : '';
}

/** True when a valid block has what a pointer line needs (a schema-less check may pass a bare block). */
const pointable = (v) => typeof v?.task_id === 'string' && v.task_id.trim() !== '' && ['ready for review', 'blocked'].includes(v.status) && Array.isArray(v.verdicts);

function handleValidInline(input, message, value, state, env) {
  if (!pointable(value)) {
    writeState(input, { ...state, handback: true, valid: true }, env);
    return null;
  }
  if ((state.denials ?? 0) >= MAX_BLOCKS) {
    saveReport(input, message, value, env);
    const points = unnamedPoints(input, value, state, env);
    if (points) return deny(points);
    writeState(input, { ...state, handback: true, valid: true }, env);
    return null;
  }
  const saved = saveReport(input, message, value, env);
  const notes = state.handoverNoted ? [] : handoverNotes(value, env);
  const points = state.pointsNoted ? '' : openPointNote(input, value, env);
  const next = { ...state, denials: (state.denials ?? 0) + 1, ...(notes.length ? { handoverNoted: true } : {}), ...(points ? { pointsNoted: true } : {}) };
  // Without a saved file there is nothing to point at: let the full report through, as before the inbox.
  if (!saved.ok || !writeState(input, next, env)) {
    writeState(input, { ...state, handback: true, valid: true }, env);
    return null;
  }
  return deny(
    `Hand back the one-line pointer, not the full report. Your report is saved at ${slashed(saved.value)}. ` +
    `Resend SubagentHandback with exactly this message: ${formatPointer(value, saved.value)}` +
    (notes.length ? ` First, if you can, complete the hand-over in that file (templates/handover.md): ${notes.join('; ')}.` : '') +
    (points ? ` ${points}` : ''),
  );
}

/** A workflow leaf returns through StructuredOutput, with no result block: only its open points are checked. */
function handleStructured(input, env) {
  if (!isWorkflowLeaf(input)) return null;
  const points = unnamedPoints(input, input.tool_input, readState(input, env), env);
  return points ? deny(points) : null;
}

function handlePreToolUse(input, env) {
  if (str(input.tool_name) === 'StructuredOutput' && isSubagent(input)) return handleStructured(input, env);
  if (str(input.tool_name) !== 'SubagentHandback' || !isSubagent(input)) return null;
  const message = input.tool_input?.message;
  if (typeof message !== 'string') return null;
  if (!isWorkflowLeaf(input)) return null;
  if (looksLikePointer(message)) return handlePointer(input, message, env);
  const v = validateResultText(message, env);
  const state = readState(input, env);
  if (v.ok) return handleValidInline(input, message, v.value, state, env);
  if ((state.denials ?? 0) >= MAX_BLOCKS) {
    // A report that fails the prose cap alone still names what it leaves open.
    const points = v.blockValid && v.value ? unnamedPoints(input, v.value, state, env) : '';
    if (points) return deny(points);
    writeState(input, { ...state, handback: true, valid: false }, env);
    logGateMiss(input, 'handback', v.errors, env);
    return null;
  }
  // Persist the counter before denying; without persistence a deny could repeat forever, so fail open.
  if (!writeState(input, { ...state, denials: (state.denials ?? 0) + 1 }, env)) return null;
  return deny(inlineReason(input, v.errors, env));
}

/** The final message of a leaf that ended without a hand-back, validated as a pointer or an inline report. */
function stopVerdict(input, message, env) {
  if (looksLikePointer(message) && isMarkedInvalid(message)) return { ok: false, pointer: true, marked: true, errors: ['the leaf marked its final message INVALID'] };
  if (looksLikePointer(message)) {
    const c = checkPointer(input, message, env);
    return c.ok
      ? { ok: true, value: c.value.result, lessons: true }
      : { ok: false, pointer: true, errors: [c.error], reason: `${pointerReason(c.error, inboxDir(input.session_id, env), correction(input, message, env))} ${GIVE_UP}` };
  }
  const v = validateResultText(message, env);
  // A valid block's lessons are kept even when only the prose cap failed; the inbox keeps only a fully valid report.
  if (v.ok && pointable(v.value)) saveReport(input, message, v.value, env);
  // A leaf under a forced output schema has answered through it; a block would be a second format.
  if (!v.ok && v.value === undefined && answeredBySchema(input, message, env)) return { ok: true, lessons: false };
  return { ok: v.ok, value: v.value, lessons: !!(v.blockValid && v.value), errors: v.errors, reason: v.ok ? '' : inlineReason(input, v.errors, env) };
}

function handleSubagentStop(input, env) {
  if (!isSubagent(input)) return null;
  if (!isWorkflowLeaf(input)) return null;
  const state = readState(input, env);
  if (state.handback) return null;
  const v = stopVerdict(input, str(input.last_assistant_message), env);
  if (v.lessons) captureLessons(input, v.value, env);
  if (v.ok) {
    const points = unnamedPoints(input, v.value, state, env);
    return points ? { decision: 'block', reason: `DOCTRINE-DENY:result-gate: ${points}` } : null;
  }
  if (v.marked || input.stop_hook_active === true || (state.stopBlocks ?? 0) >= MAX_BLOCKS) {
    if (v.pointer) writeInvalidStub(input, str(input.last_assistant_message), v.errors, env);
    logGateMiss(input, 'subagent-stop', v.errors, env);
    return null;
  }
  if (!writeState(input, { ...state, stopBlocks: (state.stopBlocks ?? 0) + 1 }, env)) return null;
  return { decision: 'block', reason: `DOCTRINE-DENY:result-gate: ${v.reason}` };
}

/** PreToolUse (SubagentHandback, StructuredOutput) or SubagentStop input from a workflow leaf: returns a deny or block decision object while the hand-back is invalid or not yet a pointer, else null. */
export function handle(input, env = process.env) {
  const ev = str(input.hook_event_name);
  if (ev === 'PreToolUse') return handlePreToolUse(input, env);
  if (ev === 'SubagentStop') return handleSubagentStop(input, env);
  return null;
}

if (isMain(import.meta.url)) {
  await runHook('result-gate', async (input, env) => {
    const verdict = handle(input, env);
    if (!verdict && input.hook_event_name === 'SubagentStop') await updateWriterRegistry(input, env);
    return verdict;
  });
}

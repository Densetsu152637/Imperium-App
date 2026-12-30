// Report inbox: one result file per leaf task and round under ${CLAUDE_PLUGIN_DATA}/inbox/<session_id>/, and the
// one-line pointer hand-back (doctrine-ref/1) that names it. Fallible operations return { ok, value } | { ok, error }.
import fs from 'node:fs';
import path from 'node:path';
import { dataDir, safeSegment, str } from './hook-io.mjs';
import { readState, resultExample, subagentTranscriptCandidates, validateResultText, writeState } from './result-block.mjs';

/** Longest pointer line accepted (the path alone is often 100 to 150 characters). */
export const POINTER_MAX_CHARS = 400;
/** Longest task ID in a pointer line; longer IDs are cut (see pointerTaskId). */
export const TASK_MAX_CHARS = 120;
/** Longest `open:` excerpt. */
export const OPEN_MAX_CHARS = 120;
/** Prose cap inside a result file: root opens it only on need, so it may hold more evidence than a hand-back. */
export const FILE_PROSE_CAP_CHARS = 6000;
/** Largest result file read. */
export const FILE_MAX_BYTES = 65536;

/** How a task ID is written in a result file name, as the start text and the refusals state it. */
export const FILE_NAME_RULE = 'in <task-id>, all but A-Za-z0-9._- become _';

/** Longest first line read for a corrected line, so an over-long pointer can still be answered. */
const CORRECTABLE_MAX_CHARS = 4000;

const POINTER_RE = /^RESULT (\S(?:.*?\S)?) \| (ready for review|blocked) \| (\d+)\/(\d+) pass \| (\S(?:.*?\S)?)(?: \| open: (\S.*))?$/;
const FENCE_RE = /^\s*`{3,}/m;
const INVALID_RE = /^\s*INVALID\s+/;

const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });

/** A path with forward slashes, as the hooks show paths to agents. */
export const slashed = (p) => String(p).split('\\').join('/');

/** The session's inbox folder. */
export function inboxDir(sessionId, env = process.env) {
  return path.join(dataDir(env), 'inbox', safeSegment(sessionId));
}

/** File name of a task's result for one round (1-based). */
export function resultFileName(taskId, round) {
  return `${safeSegment(taskId)}.r${round}.md`;
}

/** The first round of a task with no result file yet in dir. */
export function nextRound(dir, taskId) {
  let round = 1;
  while (fs.existsSync(path.join(dir, resultFileName(taskId, round)))) round++;
  return round;
}

/** Verdict counts of a result value: { passed, failed, nulls, total, open }. */
export function countVerdicts(result) {
  const verdicts = Array.isArray(result?.verdicts) ? result.verdicts : [];
  const passed = verdicts.filter((v) => v?.pass === true).length;
  const failed = verdicts.filter((v) => v?.pass === false).length;
  const total = verdicts.length;
  return { passed, failed, nulls: total - passed - failed, total, open: result?.status === 'blocked' || passed < total };
}

const oneLine = (s, max) => {
  const t = str(s).replace(/\s+/g, ' ').replace(/\|/g, '/').trim();
  return t.length > max ? `${t.slice(0, max - 3).trimEnd()}...` : t;
};

/** A task ID as a pointer line carries it: whitespace runs become one space, `|` becomes `/`, at most
 *  TASK_MAX_CHARS characters. The pointer, the file name and the consistency check all use this form. */
export function pointerTaskId(taskId) {
  return oneLine(taskId, TASK_MAX_CHARS);
}

/** The `open:` excerpt: the first verdict not passed, else (blocked) the next action. */
export function openExcerpt(result) {
  const first = (result?.verdicts ?? []).find((v) => v?.pass !== true);
  const text = first ? `${first.goal} (${first.pass === false ? 'false' : 'null'})` : `blocked: ${str(result?.next_action?.action)}`;
  return oneLine(text, OPEN_MAX_CHARS);
}

/** The pointer line for a result value stored at file. */
export function formatPointer(result, file) {
  const c = countVerdicts(result);
  const head = `RESULT ${pointerTaskId(result.task_id)} | ${result.status} | ${c.passed}/${c.total} pass | ${slashed(file)}`;
  return c.open ? `${head} | open: ${openExcerpt(result)}` : head;
}

/** True when the message is meant as a pointer: it starts with "RESULT " (or "INVALID RESULT ") and holds no fenced block. */
export function looksLikePointer(message) {
  return /^\s*(?:INVALID\s+)?RESULT\s/.test(str(message)) && !FENCE_RE.test(str(message));
}

/** True when a pointer carries the INVALID marker: the leaf gave up on a valid result file. */
export function isMarkedInvalid(message) {
  return INVALID_RE.test(str(message));
}

/** Parse a pointer line: Result of { taskId, status, passed, total, file, open }. */
export function parsePointer(message, { max = POINTER_MAX_CHARS, openMax = OPEN_MAX_CHARS } = {}) {
  const text = str(message).trim();
  if (/[\r\n]/.test(text)) return err('the pointer must be a single line with nothing before or after it');
  if (text.length > max) return err(`the pointer is ${text.length} characters (cap ${max})`);
  const m = POINTER_RE.exec(text);
  if (!m) return err('the line does not match "RESULT <task_id> | <status> | <passed>/<total> pass | <file>[ | open: <excerpt>]"');
  const [, taskId, status, passed, total, file, open] = m;
  if (open && open.length > openMax) return err(`the open excerpt is ${open.length} characters (cap ${openMax})`);
  return ok({ taskId, status, passed: Number(passed), total: Number(total), file, open: open ?? null });
}

/** True when file sits directly in dir (no subfolder), as the rollup lists files. */
function isDirectChild(dir, file) {
  const fold = (p) => (process.platform === 'win32' ? path.resolve(p).toLowerCase() : path.resolve(p));
  return path.dirname(fold(file)) === fold(dir);
}

export function readText(file) {
  try {
    const size = fs.statSync(file).size;
    if (size > FILE_MAX_BYTES) return err(`the result file is ${size} bytes (cap ${FILE_MAX_BYTES}); move long evidence to a "details" file`);
    return ok(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  } catch (e) {
    return err(`the result file ${slashed(file)} cannot be read (${e.code ?? 'error'}); write it first`);
  }
}

/** Read and validate a result file: Result of the result value. */
export function readResultFile(file, env = process.env) {
  const text = readText(file);
  if (!text.ok) return text;
  const v = validateResultText(text.value, env, { proseCap: FILE_PROSE_CAP_CHARS });
  return v.ok ? ok(v.value) : err(`the result file ${slashed(file)} is invalid: ${v.errors.join('; ')}`);
}

export function consistency(p, result) {
  const c = countVerdicts(result);
  const errors = [
    pointerTaskId(result.task_id) !== p.taskId && `task id "${p.taskId}" differs from the file's "${pointerTaskId(result.task_id)}"`,
    result.status !== p.status && `status "${p.status}" differs from the file's "${result.status}"`,
    (c.passed !== p.passed || c.total !== p.total) && `"${p.passed}/${p.total} pass" differs from the file's ${c.passed}/${c.total}`,
    c.open && !p.open && 'an "| open: <excerpt>" part is required when a verdict is false or null or the status is blocked',
    !c.open && p.open && 'the "| open:" part is only for a false or null verdict or a blocked status; drop it',
  ].filter(Boolean);
  return errors.length ? err(errors.join('; ')) : ok(result);
}

/** Check a pointer hand-back against the session inbox: Result of { pointer, result }. */
export function checkPointer(input, message, env = process.env) {
  const p = parsePointer(message);
  if (!p.ok) return p;
  const dir = inboxDir(input.session_id, env);
  // "." and ".." segments are refused on every OS: Windows resolves them lexically, POSIX through the real folders
  // (a missing or symlinked folder changes the result), so allowing them would make the check OS-dependent.
  if (p.value.file.split(/[\\/]/).some((seg) => seg === '.' || seg === '..')) return err('the file path must not contain "." or ".." segments');
  const file = path.resolve(p.value.file);
  if (!path.isAbsolute(p.value.file) || !isDirectChild(dir, file)) return err(`the file must be an absolute path directly in the session inbox ${slashed(dir)}/ (no subfolder)`);
  const base = path.basename(file);
  const want = new RegExp(`^${safeSegment(p.value.taskId).replace(/[.]/g, '\\.')}\\.r[1-9][0-9]*\\.md$`);
  if (!want.test(base)) return err(`the file name must be ${resultFileName(p.value.taskId, 'N')} (N the round, from 1)`);
  const result = readResultFile(file, env);
  if (!result.ok) return result;
  const checked = consistency(p.value, result.value);
  return checked.ok ? ok({ pointer: p.value, result: result.value }) : checked;
}

/** Save a full report to the next free round file of its task: Result of the file path. */
export function saveReport(input, text, result, env = process.env) {
  try {
    const dir = inboxDir(input.session_id, env);
    fs.mkdirSync(dir, { recursive: true });
    const id = pointerTaskId(result.task_id);
    const file = path.join(dir, resultFileName(id, nextRound(dir, id)));
    fs.writeFileSync(file, `${str(text).trim()}\n`, { encoding: 'utf8', flag: 'wx' });
    return ok(file);
  } catch (e) {
    return err(String(e?.message ?? e));
  }
}

/**
 * Record a hand-back the gate let through without a valid result file: a stub at the task's next round (or
 * invalid-<agent_id> when the line names no task) that holds no result block, so the rollup shows it as INVALID.
 * Result of the stub path.
 */
export function writeInvalidStub(input, message, errors, env = process.env) {
  try {
    const dir = inboxDir(input.session_id, env);
    fs.mkdirSync(dir, { recursive: true });
    const parsed = parsePointer(str(message).replace(INVALID_RE, ''));
    const id = parsed.ok ? parsed.value.taskId : `invalid-${safeSegment(input.agent_id)}`;
    const file = path.join(dir, resultFileName(id, nextRound(dir, id)));
    const body = [
      `INVALID hand-back from agent ${str(input.agent_id)}: no valid result file. Do not accept this task.`,
      `Problems: ${errors.join('; ')}`,
      `Hand-back as sent: ${oneLine(message, 600)}`,
    ].join('\n\n');
    fs.writeFileSync(file, `${body}\n`, { encoding: 'utf8', flag: 'wx' });
    return ok(file);
  } catch (e) {
    return err(String(e?.message ?? e));
  }
}

/**
 * Retire an INVALID stub once a valid pointer supersedes it: rename it to `<name>.superseded`, which the rollup
 * skips. Nothing happens when the valid file is the stub's own path (the leaf overwrote it) or the file no longer
 * starts as a stub. Result of the new path, or null when nothing was renamed.
 */
export function retireStub(stub, validFile) {
  const fold = (p) => (process.platform === 'win32' ? path.resolve(p).toLowerCase() : path.resolve(p));
  if (fold(stub) === fold(validFile)) return ok(null);
  try {
    if (!fs.readFileSync(stub, 'utf8').startsWith('INVALID hand-back')) return ok(null);
    fs.renameSync(stub, `${stub}.superseded`);
    return ok(`${stub}.superseded`);
  } catch (e) {
    return e?.code === 'ENOENT' ? ok(null) : err(String(e?.message ?? e));
  }
}

/**
 * True when dir holds a later round of the same task than round `round` of the file base `stem`. Names are compared
 * without case on every OS, as withholding a line is safe. The agent's own INVALID stub (`stub`) is not a round.
 */
function hasLaterRound(dir, stem, round, stub) {
  const prefix = `${stem}.r`.toLowerCase();
  const isOwnStub = (name) => {
    if (!stub || name !== path.basename(stub)) return false;
    const text = readText(path.join(dir, name));
    return text.ok && text.value.startsWith('INVALID hand-back');
  };
  return fs.readdirSync(dir).some((name) => name.toLowerCase().startsWith(prefix)
    && Number(/^(\d+)\.md$/i.exec(name.slice(prefix.length))?.[1] ?? 0) > round
    && !isOwnStub(name));
}

/** Store when this agent started, once (a resumed agent keeps its first start). Never throws. */
export function recordAgentStart(input, env = process.env, now = Date.now()) {
  if (!str(input.session_id) || !str(input.agent_id)) return;
  const state = readState(input, env);
  if (!Number.isFinite(state.startedAt)) writeState(input, { ...state, startedAt: now }, env);
}

/** When this agent started (ms): the recorded start, else its transcript's birth time, else null. */
function agentStartedAt(input, env) {
  const recorded = readState(input, env).startedAt;
  if (Number.isFinite(recorded)) return recorded;
  for (const file of subagentTranscriptCandidates(input)) {
    try {
      const born = fs.statSync(file).birthtimeMs;
      if (born > 0) return born;
    } catch {
      /* try the next candidate */
    }
  }
  return null;
}

/**
 * The sentence giving the corrected line for a wrong pointer, or ''. Only the line's form is repaired, so it is offered
 * only when the message's first line parses as a pointer, names a result file directly in the inbox that is named for
 * and holds the line's own uncut task, holds the line's status and pass counts, was written after this agent started
 * (unknown start: no line), and has no later round. A line over the length caps is read all the same, as the offered
 * line cuts its excerpt. Writes nothing. The line is checked again when sent.
 */
export function correction(input, message, env = process.env) {
  const first = str(message).replace(INVALID_RE, '').trim().split(/\r?\n/)[0];
  const parsed = parsePointer(first, { max: CORRECTABLE_MAX_CHARS, openMax: Infinity });
  if (!parsed.ok) return '';
  const claim = parsed.value;
  const dir = inboxDir(input.session_id, env);
  const file = path.resolve(claim.file);
  if (!path.isAbsolute(claim.file) || !isDirectChild(dir, file)) return '';
  const read = readResultFile(file, env);
  if (!read.ok) return '';
  const result = read.value;
  const id = pointerTaskId(result.task_id);
  const stem = safeSegment(id);
  const name = path.basename(file);
  const round = name.startsWith(`${stem}.r`) ? /^([1-9][0-9]*)\.md$/.exec(name.slice(stem.length + 2))?.[1] : null;
  // A cut or rewritten task ID may stand for two tasks.
  if (id !== result.task_id || id !== claim.taskId || !round) return '';
  const counts = countVerdicts(result);
  if (claim.status !== result.status || claim.passed !== counts.passed || claim.total !== counts.total) return '';
  const started = agentStartedAt(input, env);
  if (started === null || fs.statSync(file).mtimeMs < started) return '';
  if (hasLaterRound(dir, stem, Number(round), readState(input, env).stub)) return '';
  return ` Send exactly this line: ${formatPointer(result, file)}`;
}

/** The instruction a leaf gets when its pointer fails; fix is the `correction` sentence, or ''. */
export function pointerReason(error, dir, fix = '') {
  if (fix) return `Your pointer hand-back failed: ${error}.${fix}`;
  return (
    `Your pointer hand-back failed: ${error}. ` +
    `Write your full report (prose, then the doctrine-result/1 block as the last fenced json block) to ${slashed(dir)}/<task-id>.r<N>.md ` +
    `(N the round, from 1; ${FILE_NAME_RULE}), then hand back exactly one line: RESULT <task_id> | <status> | <passed>/<total> pass | <file>, ` +
    `adding " | open: <first false or null goal>" only when a verdict is false or null or the status is blocked.` +
    fix + resultExample()
  );
}

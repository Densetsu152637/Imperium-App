// Result block extraction/validation, workflow-leaf detection, gate state and lesson capture.
import fs from 'node:fs';
import path from 'node:path';
import {
  RESULT_SCHEMA_ID, appendJsonl, candidatesPath, dataDir, readJsonFile, resultSchemaPath, safeSegment, str,
} from './hook-io.mjs';
import { validate } from './json-schema.mjs';

/** Prose cap: characters of the report outside the result block (about 150 words). */
export const PROSE_CAP_CHARS = 1200;

/**
 * Find the fenced ```json blocks in text. Returns [{ text, line, open, close }] in document order;
 * `open` and `close` are the 0-based indices of the two fence lines.
 */
export function fencedJsonBlocks(text) {
  const lines = String(text ?? '').split(/\r?\n/);
  const blocks = [];
  let open = null;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!open) {
      const m = /^\s*(`{3,})\s*json\s*$/i.exec(line);
      if (m) open = { fence: m[1].length, start: i + 1, openIdx: i, body: [] };
    } else {
      const m = /^\s*(`{3,})\s*$/.exec(line);
      if (m && m[1].length >= open.fence) {
        blocks.push({ text: open.body.join('\n'), line: open.start, open: open.openIdx, close: i });
        open = null;
      } else {
        open.body.push(line);
      }
    }
  }
  return blocks;
}

/** The result schema object, or null when it cannot be read. */
export function loadSchema(env = process.env) {
  const schema = readJsonFile(resultSchemaPath(env));
  return schema && typeof schema === 'object' ? schema : null;
}

/** The schema id the result block must carry: the schema's own const, else the default id. */
export function schemaId(schema) {
  const c = schema?.properties?.schema?.const;
  return typeof c === 'string' && c ? c : RESULT_SCHEMA_ID;
}

/**
 * The two harmless written forms, read the same by every reader: a string next_action is root's action and a string
 * in gaps is a one-item list. A string lesson is not converted: it is refused, so the leaf can give its trigger.
 */
function readForms(v) {
  const out = { ...v };
  if (typeof v.next_action === 'string') out.next_action = { action: v.next_action, owner: 'root' };
  if (typeof v.gaps === 'string') out.gaps = [v.gaps];
  return out;
}

/**
 * Locate the result block: the last fenced json block whose object has "schema" equal to the id.
 * Returns { found: true, value, line, open, close } | { found: false, malformed: string|null }.
 */
export function extractResult(text, id = RESULT_SCHEMA_ID) {
  const blocks = fencedJsonBlocks(text);
  let malformed = null;
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i];
    let v;
    try {
      v = JSON.parse(b.text);
    } catch (e) {
      if (malformed === null && b.text.includes(id)) malformed = `the fenced json block at line ${b.line} that mentions "${id}" is not valid JSON (${String(e.message).slice(0, 100)})`;
      continue;
    }
    if (v && typeof v === 'object' && !Array.isArray(v) && v.schema === id) return { found: true, value: readForms(v), line: b.line, open: b.open, close: b.close };
  }
  return { found: false, malformed };
}

/** Characters of the text outside lines open..close (the result block with its fences), trimmed. */
export function proseLength(text, open, close) {
  const lines = String(text ?? '').split(/\r?\n/);
  return lines.filter((_, i) => i < open || i > close).join('\n').trim().length;
}

function proseError(n, cap) {
  return `the prose outside the result block is ${n} characters (cap ${cap}${cap === PROSE_CAP_CHARS ? ', about 150 words' : ''}); shorten it and move longer evidence to a file named in the block's optional "details" field`;
}

/** Validate message text (opts.proseCap: the prose cap, default PROSE_CAP_CHARS). Returns { ok, blockValid?, errors, value?, schemaLoaded }. */
export function validateResultText(text, env = process.env, opts = {}) {
  const cap = opts.proseCap ?? PROSE_CAP_CHARS;
  const schema = loadSchema(env);
  const id = schemaId(schema);
  const r = extractResult(text, id);
  if (!r.found) {
    return {
      ok: false,
      schemaLoaded: !!schema,
      errors: [r.malformed || `no fenced json block with "schema": "${id}" found (the block must be the last fenced json block of the message)`],
    };
  }
  const prose = proseLength(text, r.open, r.close);
  const proseErrors = prose > cap ? [proseError(prose, cap)] : [];
  if (!schema) return { ok: !proseErrors.length, blockValid: true, value: r.value, errors: proseErrors, schemaLoaded: false };
  const v = validate(schema, r.value);
  return { ok: v.valid && !proseErrors.length, blockValid: v.valid, value: r.value, errors: [...v.errors.slice(0, 12), ...proseErrors], schemaLoaded: true };
}

/** The message that tells a leaf how to fix its result block, listing the validation errors. */
export function gateReason(errors, id = RESULT_SCHEMA_ID) {
  return (
    `Your final report must end with a fenced json result block ("schema": "${id}") that matches the result template, after at most ${PROSE_CAP_CHARS} characters of prose. ` +
    `Problems: ${errors.join('; ')}. ` +
    `Resend your report with a valid block as the last fenced json block.`
  );
}

/** A complete minimal block that passes validation, for refusals. It ends with a line break so text may follow. */
export function resultExample(id = RESULT_SCHEMA_ID) {
  const example = {
    schema: id,
    task_id: '<task-id>',
    status: 'ready for review',
    verdicts: [{ goal: '<goal>', pass: null, evidence: '<command and result>' }],
    commits: [],
    paths: [],
    next_action: { action: '<next step>', owner: 'root' },
    lessons: [],
    gaps: [],
  };
  return `\nMinimal block that passes (fill in <...>; set pass true or false once checked; a lesson is {"trigger","lesson"}):\n\`\`\`json\n${JSON.stringify(example)}\n\`\`\`\n`;
}

/* ---------- workflow leaf detection ---------- */

function textOf(record) {
  const c = record?.message?.content ?? record?.content ?? record?.text;
  if (typeof c === 'string') return [c];
  if (Array.isArray(c)) return c.map((b) => (typeof b === 'string' ? b : str(b?.text))).filter(Boolean);
  return [];
}

function startsAsLeaf(s) {
  const stripped = s.replace(/<system-reminder>[\s\S]*?<\/system-reminder>/g, '').trimStart();
  return /^Role:\s*leaf\s*;/.test(stripped);
}

function readHead(file, bytes = 262144) {
  const fd = fs.openSync(file, 'r');
  try {
    const buf = Buffer.alloc(bytes);
    const n = fs.readSync(fd, buf, 0, bytes, 0);
    return buf.subarray(0, n).toString('utf8');
  } finally {
    fs.closeSync(fd);
  }
}

/** Likely transcript paths of the subagent behind a hook input, most specific first. */
export function subagentTranscriptCandidates(input) {
  const out = [];
  if (str(input.agent_transcript_path)) out.push(input.agent_transcript_path);
  if (str(input.transcript_path) && str(input.session_id) && str(input.agent_id)) {
    out.push(path.join(path.dirname(input.transcript_path), input.session_id, 'subagents', `agent-${input.agent_id}.jsonl`));
  }
  return out;
}

/** Plugin agents of this plugin are workflow leaves by construction (their body says `Role: leaf.`). */
export const PLUGIN_AGENT_TYPE = /^doctrine:[a-z0-9]+(?:-[a-z0-9]+)*$/;

/** True when the subagent is a Doctrine plugin agent (`agent_type` "doctrine:<profile>") or its first prompt starts
 *  with "Role: leaf;" (a workflow leaf dispatched as another agent type). False when unknown. */
export function isWorkflowLeaf(input) {
  if (PLUGIN_AGENT_TYPE.test(str(input?.agent_type))) return true;
  for (const file of subagentTranscriptCandidates(input)) {
    try {
      const head = readHead(file);
      const lines = head.split(/\r?\n/).filter((l) => l.trim());
      for (const line of lines.slice(0, 8)) {
        let rec;
        try {
          rec = JSON.parse(line);
        } catch {
          continue;
        }
        const role = rec?.message?.role ?? rec?.role ?? rec?.type;
        if (role !== 'user') continue;
        const parts = textOf(rec);
        return parts.some(startsAsLeaf) || startsAsLeaf(parts.join(''));
      }
    } catch {
      /* try the next candidate */
    }
  }
  return false;
}

/* ---------- gate state ---------- */

function statePath(input, env) {
  return path.join(dataDir(env), 'state', safeSegment(input.session_id), `${safeSegment(input.agent_id)}.json`);
}

/** The gate state of one subagent (denial counters, handback flag); {} when none is stored. */
export function readState(input, env = process.env) {
  const s = readJsonFile(statePath(input, env));
  return s && typeof s === 'object' ? s : {};
}

/** Returns true when the state was persisted. */
export function writeState(input, state, env = process.env) {
  try {
    const file = statePath(input, env);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, JSON.stringify(state), 'utf8');
    return true;
  } catch {
    return false;
  }
}

/** Record in gate-misses.jsonl that a leaf finished without a valid result block. Never throws. */
export function logGateMiss(input, via, errors, env = process.env) {
  try {
    appendJsonl(path.join(dataDir(env), 'gate-misses.jsonl'), {
      ts: new Date().toISOString(),
      session_id: str(input.session_id),
      agent_id: str(input.agent_id),
      via,
      errors,
    });
  } catch {
    /* ignore */
  }
}

/* ---------- lesson capture ---------- */

function cleanLesson(l) {
  if (!l || typeof l !== 'object') return null;
  if (typeof l.trigger !== 'string' || typeof l.lesson !== 'string') return null;
  if (!l.trigger.trim() || !l.lesson.trim()) return null;
  return {
    trigger: l.trigger.slice(0, 200),
    lesson: l.lesson.slice(0, 500),
    evidence: typeof l.evidence === 'string' ? l.evidence.slice(0, 300) : undefined,
  };
}

/**
 * Append the result's lessons to the candidates file, deduplicated by agent_id + task_id.
 * Returns the number of entries written.
 */
export function captureLessons(input, result, env = process.env) {
  if (!result || typeof result !== 'object' || !Array.isArray(result.lessons)) return 0;
  const agentId = str(input.agent_id);
  const taskId = typeof result.task_id === 'string' ? result.task_id : '';
  if (!agentId || !taskId) return 0;
  const lessons = result.lessons.map(cleanLesson).filter(Boolean).slice(0, 5);
  if (!lessons.length) return 0;
  const file = candidatesPath(env);
  try {
    if (fs.existsSync(file)) {
      for (const line of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
        if (!line.trim()) continue;
        try {
          const e = JSON.parse(line);
          if (e.agent_id === agentId && e.task_id === taskId) return 0;
        } catch {
          /* skip bad line */
        }
      }
    }
    const ts = new Date().toISOString();
    for (const l of lessons) {
      appendJsonl(file, {
        ts,
        session_id: str(input.session_id),
        agent_id: agentId,
        task_id: taskId,
        cwd: str(input.cwd),
        trigger: l.trigger,
        lesson: l.lesson,
        evidence: l.evidence ?? '',
      });
    }
    return lessons.length;
  } catch {
    return 0;
  }
}

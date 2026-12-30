#!/usr/bin/env node
// Report inbox rollup for root: one line per leaf task (its latest round), the open items (false or null verdicts,
// blocked tasks) and which tasks changed since root last looked. Reads ${CLAUDE_PLUGIN_DATA}/inbox/<session_id>/.
// With --findings it lists one task's findings instead, and can check the pointer line the leaf handed back.
//
//   node scripts/inbox.mjs (--session <id> | --dir <path>) [--open] [--since] [--peek] [--json]
//   node scripts/inbox.mjs (--session <id> | --dir <path>) --findings <task-id> [--pointer <line>] [--details] [--json]
//
// --open     only tasks with open items or status blocked
// --since    only tasks whose result file changed since the last look
// --peek     do not move the last-look mark (stored in <inbox>/.last-look)
// --json     print the rollup (or the findings) as JSON
// --findings the findings of the task's latest round: the block's findings array, else its false or null verdicts
//            (ids V<n>); a file with no result block lists its prose headings or list items starting F<n>, D<n> or
//            R<n>; a result block that names the schema but is not valid JSON is printed as a warning line.
//            Ids are printed, nothing is accepted: root decides.
// --pointer  the leaf's pointer line; checked against the latest round file (counts, status, task, file name).
// --details  also read the block's optional "details" file and print it; without this flag that file is never opened.
// Exit 0 on success (also for an empty or missing inbox), 1 when a findings lookup fails, the pointer does not
// match or a requested details file cannot be read, 2 on a usage error.
import fs from 'node:fs';
import path from 'node:path';
import { isMain, safeSegment, str } from './hooks/lib/hook-io.mjs';
import {
  consistency, countVerdicts, inboxDir, parsePointer, pointerTaskId, readResultFile, readText, slashed,
} from './hooks/lib/report-inbox.mjs';
import { extractResult, loadSchema, schemaId } from './hooks/lib/result-block.mjs';
import { handoverNotes } from './hooks/lib/handover.mjs';

const FILE_RE = /^(.+)\.r([1-9][0-9]*)\.md$/;
const MARK_FILE = '.last-look';
const ACTION_MAX = 80;
const TITLE_MAX = 200;
/** A prose finding: a heading, list item or bold line starting with the id, or the id followed by a colon. */
const PROSE_ID_RE = /^\s*(?:#{1,6}\s+|(?:[-*]|\d+[.)])\s+|\*\*)([FDR]\d{1,4})\b|^\s*([FDR]\d{1,4}):/;
const LOCATOR_RE = /([A-Za-z0-9_./\\-]+\.[A-Za-z0-9]+:\d+)/;
export const USAGE = 'usage: node scripts/inbox.mjs (--session <id> | --dir <path>) [--open] [--since] [--peek] [--json]\n'
  + '       node scripts/inbox.mjs (--session <id> | --dir <path>) --findings <task-id> [--pointer <line>] [--details] [--json]';

const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });

/** Parse argv: Result of { dir, findings, pointer, open, since, peek, json, details }. */
export function parseArgs(argv, env = process.env) {
  const flags = { open: false, since: false, peek: false, json: false, details: false };
  let dir = null;
  let findings = null;
  let pointer = null;
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--session' || a === '--dir') {
      const v = argv[++i];
      if (!v) return err(`${a} needs a value`);
      dir = a === '--dir' ? path.resolve(v) : inboxDir(v, env);
    } else if (a === '--findings' || a === '--pointer') {
      const v = argv[++i];
      if (!v) return err(`${a} needs a value`);
      if (a === '--findings') findings = v;
      else pointer = v;
    } else if (a.startsWith('--') && a.slice(2) in flags) {
      flags[a.slice(2)] = true;
    } else {
      return err(`unknown argument: ${a}`);
    }
  }
  if (!dir) return err('give --session <id> or --dir <path>');
  if (pointer !== null && findings === null) return err('--pointer needs --findings <task-id>');
  if (findings !== null && (flags.open || flags.since || flags.peek)) return err('--open, --since and --peek belong to the rollup, not to --findings');
  if (findings === null && flags.details) return err('--details needs --findings <task-id>');
  return ok({ dir, findings, pointer, ...flags });
}

function listFiles(dir) {
  try {
    return fs.readdirSync(dir).filter((f) => FILE_RE.test(f));
  } catch {
    return [];
  }
}

const mtimeOf = (file) => {
  try {
    return fs.statSync(file).mtimeMs;
  } catch {
    return 0;
  }
};

/** The newest round file per task segment: [{ seg, round, file, mtime }]. */
export function latestRounds(dir) {
  const best = new Map();
  for (const name of listFiles(dir)) {
    const [, seg, r] = FILE_RE.exec(name);
    const entry = { seg, round: Number(r), file: path.join(dir, name), mtime: mtimeOf(path.join(dir, name)) };
    const prev = best.get(seg);
    if (!prev || entry.round > prev.round) best.set(seg, entry);
  }
  return [...best.values()].sort((a, b) => a.mtime - b.mtime || a.seg.localeCompare(b.seg));
}

const cut = (s, max) => {
  const t = String(s ?? '').replace(/\s+/g, ' ').trim();
  return t.length > max ? `${t.slice(0, max - 3).trimEnd()}...` : t;
};

/** One task's rollup entry from its result file. */
export function taskEntry(e, mark, env = process.env) {
  const r = readResultFile(e.file, env);
  const changed = e.mtime > mark;
  if (!r.ok) return { task: e.seg, round: e.round, file: slashed(e.file), changed, invalid: r.error, open: [r.error] };
  const v = r.value;
  const c = countVerdicts(v);
  const open = (v.verdicts ?? []).filter((x) => x.pass !== true).map((x) => `${cut(x.goal, 100)} (${x.pass === false ? 'false' : 'null'})`);
  if (v.status === 'blocked') open.unshift(`blocked: ${cut(v.next_action?.action, ACTION_MAX)}`);
  const gaps = v.handover === undefined ? [] : handoverNotes(v, env);
  if (gaps.length) open.push(`hand-over gaps: ${cut(gaps.join('; '), 160)}`);
  return {
    task: v.task_id, round: e.round, file: slashed(e.file), changed, status: v.status, ...c,
    next: `${v.next_action?.owner}: ${cut(v.next_action?.action, ACTION_MAX)}`, open,
  };
}

/** The text line of one entry. */
export function formatEntry(t) {
  const flag = t.changed ? '*' : ' ';
  if (t.invalid) return `${flag} ${t.task} r${t.round} | INVALID | ${t.file}`;
  const counts = `${t.passed}/${t.total} pass${t.failed ? `, ${t.failed} false` : ''}${t.nulls ? `, ${t.nulls} null` : ''}`;
  return `${flag} ${t.task} r${t.round} | ${t.status} | ${counts} | next: ${t.next} | ${t.file}`;
}

function readMark(dir) {
  try {
    const n = Number(fs.readFileSync(path.join(dir, MARK_FILE), 'utf8').trim());
    return Number.isFinite(n) ? n : 0;
  } catch {
    return 0;
  }
}

function writeMark(dir, ms) {
  try {
    if (fs.existsSync(dir)) fs.writeFileSync(path.join(dir, MARK_FILE), String(ms), 'utf8');
  } catch {
    /* the mark is a convenience; a failed write only repeats changes next time */
  }
}

/** Build the rollup for parsed options: { dir, tasks, changed, openCount }. Moves the mark unless peek. */
export function rollup(opts, env = process.env, now = Date.now()) {
  const mark = readMark(opts.dir);
  const all = latestRounds(opts.dir).map((e) => taskEntry(e, mark, env));
  const tasks = all.filter((t) => (!opts.open || t.open.length) && (!opts.since || t.changed));
  if (!opts.peek) writeMark(opts.dir, now);
  return { dir: slashed(opts.dir), tasks, total: all.length, changed: all.filter((t) => t.changed).length, openCount: all.filter((t) => t.open.length).length };
}

/** The text report of a rollup. */
export function formatRollup(r) {
  const head = `Inbox ${r.dir}/: ${r.total} task(s), ${r.changed} changed since last look (*), ${r.openCount} with open items`;
  const body = r.tasks.flatMap((t) => [formatEntry(t), ...t.open.map((o) => `    open: ${o}`)]);
  return [head, ...body].join('\n');
}

/* ---------- findings ---------- */

const fold = (p) => (process.platform === 'win32' ? path.resolve(p).toLowerCase() : path.resolve(p));

/** One finding: { id, source, title, locator, severity, evidence }. */
const finding = (id, source, title, extra = {}) => ({
  id, source, title: cut(title, TITLE_MAX), locator: extra.locator ?? null, severity: extra.severity ?? null, evidence: extra.evidence ?? null,
});

/** Findings of a result block: its findings array, then one per verdict not passed. */
function blockItems(value) {
  const list = Array.isArray(value.findings) ? value.findings : [];
  const fromList = list
    .filter((f) => f && typeof f === 'object' && str(f.id).trim() !== '')
    .map((f) => finding(str(f.id).trim(), 'finding', str(f.title), {
      locator: str(f.location) || null, severity: str(f.severity) || null, evidence: str(f.evidence) || null,
    }));
  const verdicts = Array.isArray(value.verdicts) ? value.verdicts : [];
  const fromVerdicts = verdicts
    .map((v, i) => ({ v, i }))
    .filter(({ v }) => v?.pass !== true)
    .map(({ v, i }) => finding(`V${i + 1}`, 'verdict', `${str(v?.goal)} (${v?.pass === false ? 'false' : 'null'})`, { evidence: str(v?.evidence) || null }));
  return [...fromList, ...fromVerdicts];
}

/** Findings written as prose: headings, list items or bold lines starting F<n>, D<n> or R<n>, first id kept. The
 *  locator is the first path:line in the finding's own lines (its heading and the lines after it, up to the next). */
export function proseItems(text) {
  const items = [];
  const seen = new Set();
  let current = null;
  for (const line of String(text ?? '').split(/\r?\n/)) {
    const m = PROSE_ID_RE.exec(line);
    if (m && !seen.has(m[1] ?? m[2])) {
      const id = m[1] ?? m[2];
      seen.add(id);
      const title = line.slice(m[0].length).replace(/\*\*/g, '').replace(/^[\s:.)\-]+/, '');
      current = { id, title, locator: LOCATOR_RE.exec(line)?.[1] ?? null };
      items.push(current);
    } else if (m) {
      current = null;
    } else if (current && current.locator === null) {
      const loc = LOCATOR_RE.exec(line);
      if (loc) current.locator = loc[1];
    }
  }
  return items.map((f) => finding(f.id, 'prose', f.title, { locator: f.locator }));
}

/** The findings of one result file's text: Result of { form: 'json' | 'prose', items, warning, details }. A result block
 *  that names the schema but is not valid JSON is reported as a warning beside the prose findings, not hidden.
 *  details is the block's optional "details" path (null when none is named or there is no block). */
export function findingsOf(text, env = process.env) {
  const block = extractResult(text, schemaId(loadSchema(env)));
  if (block.found) return ok({ form: 'json', items: blockItems(block.value), warning: null, details: str(block.value.details).trim() || null });
  return ok({ form: 'prose', items: proseItems(text), warning: block.malformed, details: null });
}

/** The text of a details file: Result of { file, text }. Read only when root asked for it (--details). */
function detailsText(file) {
  try {
    return ok({ file, text: fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '') });
  } catch (e) {
    return err(`the details file ${slashed(file)} cannot be read (${e.code ?? 'error'})`);
  }
}

/** Check a pointer line against the latest round file: { ok, errors }. */
export function pointerProblems(line, file, env = process.env) {
  const p = parsePointer(line);
  if (!p.ok) return { ok: false, errors: [p.error] };
  const errors = [];
  if (fold(p.value.file) !== fold(file)) errors.push(`the pointer names "${slashed(p.value.file)}", not the latest round ${slashed(file)}`);
  const result = readResultFile(file, env);
  if (!result.ok) return { ok: false, errors: [...errors, result.error] };
  const c = consistency(p.value, result.value);
  if (!c.ok) errors.push(...c.error.split('; '));
  return { ok: errors.length === 0, errors };
}

/** The findings of a task's latest round (and its pointer check): Result of the report object. */
export function findingsReport(opts, env = process.env) {
  // The file name is safeSegment(the raw task ID) (resultFileName), so match on that, not on the one-line pointer form.
  const seg = safeSegment(opts.findings);
  const e = latestRounds(opts.dir).find((x) => x.seg === seg);
  if (!e) return err(`no result file for task "${pointerTaskId(opts.findings)}" in ${slashed(opts.dir)}/`);
  const text = readText(e.file);
  if (!text.ok) return err(text.error);
  const f = findingsOf(text.value, env);
  if (!f.ok) return f;
  const pointer = opts.pointer === null ? null : pointerProblems(opts.pointer, e.file, env);
  let details = null;
  if (opts.details) {
    if (f.value.details === null) details = { file: null, text: null };
    else {
      const d = detailsText(f.value.details);
      if (!d.ok) return d;
      details = d.value;
    }
  }
  return ok({
    task: pointerTaskId(opts.findings), round: e.round, file: slashed(e.file), form: f.value.form, findings: f.value.items,
    warning: f.value.warning, pointer, details,
  });
}

const formatFinding = (f) => `  ${f.id} | ${f.severity ? `${f.severity} | ` : ''}${f.title}${f.locator ? ` | at ${f.locator}` : ''}`;

/** The text report of a findings report. */
export function formatFindings(r) {
  const n = r.findings.length;
  const head = `${r.task} r${r.round} (${r.form} form, ${n} finding${n === 1 ? '' : 's'}): ${r.file}`;
  const body = n ? r.findings.map(formatFinding) : ['  none'];
  const warning = r.warning ? [`warning: ${r.warning}`] : [];
  const pointer = r.pointer === null ? [] : r.pointer.ok ? ['pointer: matches the file'] : r.pointer.errors.map((e) => `pointer: ${e}`);
  const details = r.details === null ? []
    : r.details.file === null ? ['details: none named in the block']
      : [`details: ${r.details.file}`, r.details.text.replace(/\s+$/, '')];
  return [head, ...body, ...warning, ...pointer, ...details].join('\n');
}

/** CLI entry: returns the exit code. */
export function main(argv = process.argv.slice(2), env = process.env, out = process.stdout, errOut = process.stderr) {
  if (argv.includes('--help')) {
    out.write(`${USAGE}\n`);
    return 0;
  }
  const a = parseArgs(argv, env);
  if (!a.ok) {
    errOut.write(`inbox: ${a.error}\n${USAGE}\n`);
    return 2;
  }
  if (a.value.findings !== null) {
    const f = findingsReport(a.value, env);
    if (!f.ok) {
      errOut.write(`inbox: ${f.error}\n`);
      return 1;
    }
    out.write(`${a.value.json ? JSON.stringify(f.value, null, 2) : formatFindings(f.value)}\n`);
    return f.value.pointer && !f.value.pointer.ok ? 1 : 0;
  }
  const r = rollup(a.value, env);
  out.write(`${a.value.json ? JSON.stringify(r, null, 2) : formatRollup(r)}\n`);
  return 0;
}

if (isMain(import.meta.url)) process.exitCode = main();

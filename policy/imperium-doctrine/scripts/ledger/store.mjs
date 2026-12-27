// Work ledger store: an append-only JSONL event log shared by every session, folded into a board.
// Events: create, update, note, close. Appends take a lock directory; rewrites (prune) are atomic renames.
// All functions return a Result ({ ok, value } or { ok: false, error }); none throws.
import fs from 'node:fs';
import path from 'node:path';

export const STATES = ['queued', 'running', 'blocked', 'in-review', 'ci', 'merged', 'done', 'dropped'];
export const CLOSED = ['merged', 'done', 'dropped'];
// `request` marks something the owner asked for; every view lists it first.
export const REQUEST = 'request';
export const KINDS = [REQUEST, 'node', 'pr-fix', 'gate', 'review', 'chore'];
export const OWNERS = ['root', 'user', 'agent'];
export const FIELDS = ['repo', 'kind', 'title', 'state', 'owner', 'next', 'branch', 'worktree', 'pr', 'agents', 'reports', 'blockers'];
export const LIST_FIELDS = ['agents', 'reports', 'blockers'];
export const PRUNE_DAYS = 14;
const VALUE_MAX = 300;
const NOTES_KEPT = 5;
const LOCK_STALE_MS = 15000;
const LOCK_WAIT_MS = 10000;
const SECRET_RE = /(eyJ[A-Za-z0-9_-]{10,}\.|api[_-]?key\s*[=:]|(password|passwd|secret|token)\s*[=:]|ghp_|gho_|github_pat_|sk-[A-Za-z0-9]{8}|xox[bp]-|AKIA[0-9A-Z]{12}|bearer\s)/i;

export const ok = (value) => ({ ok: true, value });
export const err = (error) => ({ ok: false, error });

/** Wrap a throwing function as a Result. */
export function attempt(fn) {
  try {
    return ok(fn());
  } catch (e) {
    return err(e instanceof Error ? e.message : String(e));
  }
}

export const paths = (dir) => ({
  dir,
  events: path.join(dir, 'events.jsonl'),
  archive: path.join(dir, 'archive.jsonl'),
  board: path.join(dir, 'board.json'),
  lock: path.join(dir, 'events.lock'),
});

function sleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

/** Run fn while holding the ledger lock (a directory created atomically; stale after 15 s). Result of fn's value. */
export function withLock(dir, fn) {
  const p = paths(dir);
  return attempt(() => {
    fs.mkdirSync(dir, { recursive: true });
    const start = Date.now();
    for (;;) {
      try {
        fs.mkdirSync(p.lock);
        break;
      } catch (e) {
        if (e.code !== 'EEXIST' && e.code !== 'EPERM' && e.code !== 'EACCES') throw e;
        // Known limit: two waiters can both see a stale lock (a holder that died over 15 s ago) and one may remove the
        // other's fresh lock. Accepted: the log stays append-only.
        try {
          if (Date.now() - fs.statSync(p.lock).mtimeMs > LOCK_STALE_MS) fs.rmdirSync(p.lock);
        } catch {
          /* released by its holder meanwhile */
        }
        if (Date.now() - start > LOCK_WAIT_MS) throw new Error('ledger lock busy; try again');
        sleep(10 + Math.floor(Math.random() * 20));
      }
    }
    try {
      return fn();
    } finally {
      try {
        fs.rmdirSync(p.lock);
      } catch {
        /* already gone */
      }
    }
  });
}

/** Parse event lines, skipping any that are not valid events. */
export function parseEvents(text) {
  const out = [];
  for (const line of String(text ?? '').split(/\r?\n/)) {
    if (!line.trim()) continue;
    try {
      const e = JSON.parse(line);
      if (e && typeof e === 'object' && typeof e.id === 'string' && typeof e.ev === 'string') out.push(e);
    } catch {
      /* a torn or foreign line never breaks the board */
    }
  }
  return out;
}

export function readEvents(file) {
  try {
    return parseEvents(fs.readFileSync(file, 'utf8').replace(/^﻿/, ''));
  } catch {
    return [];
  }
}

/** Copy known fields from an event onto an item, coercing types so a foreign or hand-edited line cannot throw. */
function applyFields(item, fields) {
  if (!fields || typeof fields !== 'object' || Array.isArray(fields)) return;
  for (const k of FIELDS) {
    if (fields[k] === undefined || fields[k] === null) continue;
    if (LIST_FIELDS.includes(k)) item[k] = Array.isArray(fields[k]) ? fields[k].map(String) : [];
    else item[k] = String(fields[k]);
  }
}

/**
 * Fold events (oldest first) into a Map of id to item. Never throws: an event that cannot be applied is skipped and
 * counted in the map's `skipped` property (and the first reason in `warning`).
 */
export function fold(events) {
  const items = new Map();
  items.skipped = 0;
  for (const e of events) {
    try {
      foldOne(items, e);
    } catch (x) {
      items.skipped++;
      items.warning ??= x instanceof Error ? x.message : String(x);
    }
  }
  return items;
}

/** Clearing the blockers means the awaited event landed: hand the item back to root as workable, unless the update says otherwise. */
function unblock(item, fields) {
  if (!Array.isArray(fields?.blockers) || fields.blockers.length > 0) return;
  if (!fields.state && item.state === 'blocked') item.state = 'queued';
  if (!fields.owner && item.owner === 'agent') item.owner = 'root';
}

function foldOne(items, e) {
  {
    const base = { updatedAt: e.ts };
    if (e.ev === 'create') {
      const item = {
        id: e.id, repo: '', kind: 'chore', title: '', state: 'queued', owner: 'root', next: '', branch: '', worktree: '', pr: '',
        agents: [], reports: [], blockers: [], notes: [], createdAt: e.ts, closedAt: '', outcome: '',
      };
      applyFields(item, e.fields);
      items.set(e.id, Object.assign(item, base, { session: e.session ?? '' }));
      return;
    }
    const item = items.get(e.id);
    if (!item) return;
    if (e.ev === 'update') {
      applyFields(item, e.fields);
      unblock(item, e.fields);
      // The session that added an item keeps it: other sessions may set, note or close it, and only a claim moves it.
      Object.assign(item, base, e.claim === true ? { session: e.session ?? '' } : {});
    } else if (e.ev === 'note') {
      item.notes = [...item.notes, { ts: e.ts, session: e.session ?? '', text: String(e.text ?? '') }].slice(-NOTES_KEPT);
      Object.assign(item, base);
    } else if (e.ev === 'close') {
      item.state = CLOSED.includes(e.outcome) ? e.outcome : 'dropped';
      item.closedAt = e.ts;
      item.outcome = String(e.text ?? '');
      item.next = '';
      item.blockers = [];
      Object.assign(item, base);
    }
  }
}

export const isOpen = (item) => !CLOSED.includes(item.state);

/** Validate raw key=value pairs into a typed field object. Result. */
export function parseFields(pairs) {
  const fields = {};
  for (const pair of pairs) {
    const i = pair.indexOf('=');
    if (i < 1) return err(`expected key=value, got "${pair}"`);
    const key = pair.slice(0, i);
    const value = pair.slice(i + 1).trim();
    if (!FIELDS.includes(key)) return err(`unknown field "${key}" (fields: ${FIELDS.join(', ')})`);
    if (value.length > VALUE_MAX) return err(`${key} is longer than ${VALUE_MAX} characters`);
    if (SECRET_RE.test(value)) return err(`${key} looks like it holds a secret; the ledger never stores secrets`);
    if (key === 'state' && !STATES.includes(value)) return err(`state must be one of ${STATES.join(', ')}`);
    if (key === 'kind' && !KINDS.includes(value)) return err(`kind must be one of ${KINDS.join(', ')}`);
    if (key === 'owner' && !OWNERS.includes(value)) return err(`owner must be one of ${OWNERS.join(', ')}`);
    fields[key] = LIST_FIELDS.includes(key) ? value.split(';').map((s) => s.trim()).filter(Boolean) : value;
  }
  return ok(fields);
}

/** Validate free text for a note or outcome. Result of the trimmed text. */
export function checkText(text) {
  const t = String(text ?? '').trim();
  if (t.length > VALUE_MAX) return err(`text is longer than ${VALUE_MAX} characters`);
  if (SECRET_RE.test(t)) return err('text looks like it holds a secret; the ledger never stores secrets');
  return ok(t);
}

/** Read the board: Map of id to item. Result. */
export function loadBoard(dir) {
  return attempt(() => fold(readEvents(paths(dir).events)));
}

function writeBoardFile(dir, items) {
  const p = paths(dir);
  const tmp = `${p.board}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify({ updatedAt: new Date().toISOString(), items: [...items.values()] }, null, 1), 'utf8');
  fs.renameSync(tmp, p.board);
}

/**
 * Append one event under the lock, after check(items) passes, and refresh board.json.
 * check returns a Result; its error aborts the append. Result of the new item (or null for a missing id).
 */
export function append(dir, event, check, now = new Date()) {
  const p = paths(dir);
  const done = withLock(dir, () => {
    const items = fold(readEvents(p.events));
    const checked = check ? check(items) : ok(null);
    if (!checked.ok) return checked;
    const e = { ts: now.toISOString(), ...event };
    fs.appendFileSync(p.events, JSON.stringify(e) + '\n', 'utf8');
    const next = fold([...readEvents(p.events)]);
    try {
      writeBoardFile(dir, next);
    } catch {
      /* the board file is a cache; the log is the truth */
    }
    return ok(next.get(event.id) ?? null);
  });
  return done.ok ? done.value : done;
}

/** Move items closed at least PRUNE_DAYS ago to archive.jsonl and rewrite the log atomically. Result of { archived }. */
export function prune(dir, now = new Date()) {
  const p = paths(dir);
  const done = withLock(dir, () => {
    const events = readEvents(p.events);
    const items = fold(events);
    const cutoff = now.getTime() - PRUNE_DAYS * 86400000;
    const old = new Set([...items.values()].filter((i) => !isOpen(i) && Date.parse(i.closedAt) <= cutoff).map((i) => i.id));
    if (old.size === 0) return ok({ archived: 0 });
    const lines = (list) => list.map((e) => JSON.stringify(e) + '\n').join('');
    fs.appendFileSync(p.archive, lines(events.filter((e) => old.has(e.id))), 'utf8');
    const tmp = `${p.events}.${process.pid}.tmp`;
    fs.writeFileSync(tmp, lines(events.filter((e) => !old.has(e.id))), 'utf8');
    fs.renameSync(tmp, p.events);
    try {
      writeBoardFile(dir, fold(readEvents(p.events)));
    } catch {
      /* cache only */
    }
    return ok({ archived: old.size });
  });
  return done.ok ? done.value : done;
}

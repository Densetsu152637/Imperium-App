// Request queue store: one small JSON file per session under <data>/queue/, so sessions never touch each other's items.
// Writes are atomic renames under a lock file with a short wait. Functions throw; callers decide what to show.
// A fork or resume goes on under a new session id with a copy of the old transcript, so this also finds the sessions
// it continues, recognises copied messages they recorded and moves their open items over once their process ended.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { acquireLock, dataDir, pause, releaseLock, safeSegment, str } from '../../hooks/lib/hook-io.mjs';
import { continuedFrom, earlierSessions } from './transcript.mjs';

export const OPEN = ['new', 'active', 'waiting'];
export const LIVE_MS = 24 * 3600 * 1000;
export const MAX_OPEN = 300;
const MAX_CLOSED = 60;
const MAX_KNOWN = 40;
export const CLOSED_DAYS = 7;
const FILE_DAYS = 90;
const DAY_MS = 86400000;
const FILE_MAX_BYTES = 1024 * 1024;

export const queueDir = (env = process.env) => path.join(dataDir(env), 'queue');
const fileOf = (session, env) => path.join(queueDir(env), `${safeSegment(session)}.json`);

const setting = (env, option, name) => String(env[`CLAUDE_PLUGIN_OPTION_${option}`] || env[name] || '').trim().toLowerCase();
/** On unless the plugin option requestQueue or DOCTRINE_REQUEST_QUEUE says false, off, no or 0. */
export const enabled = (env = process.env) => ![setting(env, 'REQUESTQUEUE', 'DOCTRINE_REQUEST_QUEUE'), String(env.DOCTRINE_REQUEST_QUEUE ?? '').trim().toLowerCase()]
  .some((v) => ['false', 'off', 'no', '0'].includes(v));
/** How long an item may wait or stay active untouched before it is listed as overdue. */
export function waitLimitMs(env = process.env) {
  const hours = Number(setting(env, 'QUEUEWAITHOURS', 'DOCTRINE_QUEUE_WAIT_HOURS'));
  return (Number.isFinite(hours) && hours > 0 ? hours : 2) * 3600 * 1000;
}

export const isOpen = (item) => OPEN.includes(item.state);
export const openItems = (state) => state.items.filter(isOpen);

const fresh = (session, now) => ({ v: 1, session, since: now, seen: now, read: 0, seq: 0, items: [], known: [], turn: {}, scan: {} });

function valid(s) {
  return s && s.v === 1 && Number.isInteger(s.seq) && Array.isArray(s.items) && Array.isArray(s.known) &&
    s.items.every((i) => i && typeof i.id === 'string' && typeof i.state === 'string' && typeof i.text === 'string') &&
    typeof s.turn === 'object' && s.turn && typeof s.scan === 'object' && s.scan;
}

/** Read a queue file without a lock. Returns null when it is missing; throws when it is damaged. */
export function readState(session, env = process.env) {
  const file = fileOf(session, env);
  let text;
  try {
    if (fs.statSync(file).size > FILE_MAX_BYTES) throw new Error('damaged: the file is too large');
    text = fs.readFileSync(file, 'utf8');
  } catch (e) {
    if (e.code === 'ENOENT') return null;
    throw e;
  }
  let state = null;
  try {
    state = JSON.parse(text);
  } catch { /* reported below */ }
  if (!valid(state)) throw new Error('damaged');
  return state;
}

function save(file, state) {
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(state), 'utf8');
  replace(tmp, file);
}

function replace(tmp, file) {
  for (let left = 5; ; left--) {
    try {
      return fs.renameSync(tmp, file);
    } catch (e) {
      // Windows refuses the rename while another process reads the file.
      if (!left || !['EPERM', 'EACCES', 'EBUSY'].includes(e.code)) throw e;
      pause(10);
    }
  }
}

function trim(state, now) {
  const closed = state.items.filter((i) => !isOpen(i) && now - i.at < CLOSED_DAYS * DAY_MS).slice(-MAX_CLOSED);
  const keep = new Set(closed);
  state.items = state.items.filter((i) => isOpen(i) || keep.has(i));
  state.known = state.known.slice(-MAX_KNOWN);
}

/**
 * Change one session's queue under its lock. change(state, info) edits the state in place and returns the result.
 * A damaged file is set aside and info.damaged names the copy; info.isNew tells a first use, info.cutShort how many
 * holders in a row died before they saved. Throws when the queue cannot be read or written.
 */
export function update(session, change, { env = process.env, now = Date.now(), waitMs = 800 } = {}) {
  const file = fileOf(session, env);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const lock = `${file}.lock`;
  const cutShort = acquireLock(lock, waitMs, 'the queue file is busy');
  try {
    let state;
    const info = { save: () => save(file, state) };
    try {
      state = readState(session, env);
    } catch (e) {
      if (!e.message.startsWith('damaged')) throw e;
      info.damaged = `${file}.damaged`;
      replace(file, info.damaged);
    }
    info.isNew = !state;
    state ??= fresh(session, now);
    if (cutShort) {
      // Saved before the work, so that input which kills every hook is noticed and passed over the second time.
      info.cutShort = state.cutShort = (state.cutShort ?? 0) + 1;
      save(file, state);
    }
    const result = change(state, info);
    delete state.cutShort;
    trim(state, now);
    save(file, state);
    return result;
  } finally {
    releaseLock(lock);
  }
}

/** Append an open item; returns it, or null when the queue is full. */
export function addItem(state, fields, now) {
  if (openItems(state).length >= MAX_OPEN) return null;
  const item = { id: `q${++state.seq}`, state: 'new', created: now, at: now, ...fields };
  state.items.push(item);
  return item;
}

/** Every other session's readable queue that has open items: [{ session, cwd, seen, items }]. */
export function otherQueues(session, env = process.env) {
  let names;
  try {
    names = fs.readdirSync(queueDir(env)).filter((n) => n.endsWith('.json'));
  } catch {
    return [];
  }
  const own = `${safeSegment(session)}.json`;
  return names.filter((n) => n !== own).flatMap((name) => {
    try {
      const s = readState(name.slice(0, -5), env);
      const items = s ? openItems(s) : [];
      return items.length ? [{ session: s.session, cwd: s.cwd, seen: s.seen, items }] : [];
    } catch {
      return [];
    }
  }).sort((a, b) => b.seen - a.seen);
}

/** Delete queue files nobody has used for a long time. Best effort, run once per session start. */
export function pruneFiles(env = process.env, now = Date.now()) {
  try {
    for (const name of fs.readdirSync(queueDir(env))) {
      const file = path.join(queueDir(env), name);
      const age = now - fs.statSync(file).mtimeMs;
      if (/\.tmp$/.test(name) ? age > DAY_MS : /\.(json|damaged)$/.test(name) && age > FILE_DAYS * DAY_MS) fs.rmSync(file);
    }
  } catch { /* the next session start tries again */ }
}

// ---- sessions a fork or resume continues: recognise what they recorded, take over what they left open ----

const MAX_SESSIONS = 6;
const CLOCK_SLACK_MS = 5000;
const SAME_SEND_MS = 2000;

/** The sessions this one continues, nearest first; undefined while there is no transcript to tell. */
export function parentsOf(file, session) {
  if (!fs.existsSync(file)) return undefined;
  return [...new Set([continuedFrom(file, session), ...earlierSessions(file, session)].filter(Boolean))];
}

/** The readable queues of the sessions this one continues, whatever their folder: [{ session, state }]. */
export function lineage(parents, env) {
  const queues = [];
  const seen = new Set();
  const todo = [...(parents ?? [])];
  while (todo.length && seen.size < MAX_SESSIONS) {
    const session = todo.shift();
    if (seen.has(session)) continue;
    seen.add(session);
    try {
      const state = readState(session, env);
      if (!state) continue;
      todo.push(...(state.parents ?? []));
      queues.push({ session, state });
    } catch { /* a damaged queue of another session is that session's to report */ }
  }
  return queues;
}

/**
 * A test for copied messages: true when an earlier session recorded this very message. The host's message id decides
 * where both sides have one; otherwise the send time and the text, because the owner may say the same thing twice.
 * Each old item answers for one message only.
 */
export function recordedBefore(parents, env, sameText, windowMs) {
  // An item split off a message stands for no message of its own.
  const items = lineage(parents, env).flatMap((q) => q.state.items.filter((i) => !i.part));
  const used = new Set();
  return (request, event) => {
    const found = items.find((i) => {
      if (used.has(i)) return false;
      if (i.mid && event.id) return i.mid === event.id && i.h === request.h;
      if (!sameText(i, request.h, request.text)) return false;
      if (i.sent) return Math.abs(i.sent - event.at) <= SAME_SEND_MS;
      return i.created >= event.at - CLOCK_SLACK_MS && i.created <= event.at + windowMs;
    });
    if (found) used.add(found);
    return Boolean(found);
  };
}

const running = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e.code !== 'ESRCH';
  }
};

/** Claude Code's register of running sessions (<config>/sessions/<pid>.json). Throws when it cannot be read. */
function registered(env) {
  const dir = path.join(str(env.CLAUDE_CONFIG_DIR) || path.join(os.homedir(), '.claude'), 'sessions');
  return fs.readdirSync(dir).filter((n) => /^\d+\.json$/.test(n)).map((n) => JSON.parse(fs.readFileSync(path.join(dir, n), 'utf8')));
}

const holds = (entries, session) => entries.some((e) => e.sessionId === session && running(e.pid));

/** True when the register shows a live process that holds `session`. A missing or unreadable register shows none. */
export function held(session, env = process.env) {
  try {
    return holds(registered(env), session);
  } catch {
    return false;
  }
}

/**
 * True only when the register of running sessions shows that this one runs and no live process holds `parent`.
 * A missing or unreadable register proves nothing.
 */
export function ended(parent, session, env = process.env) {
  try {
    const entries = registered(env);
    return !holds(entries, parent) && holds(entries, session);
  } catch {
    return false;
  }
}

/**
 * Move `items` of session `source` into `state`. The copies are saved first and only then does the source let go, so a
 * hook that dies in between leaves an item open on both sides, never on neither; a retry finds the copy by its `from`.
 * When the source cannot be written, the new copies are taken back before the error goes on.
 * Returns the copies whose source item is now closed as moved.
 */
export function moveOver(state, source, items, { pick, note, save: saveState, env, now, waitMs }) {
  const pairs = items.flatMap((item) => {
    const from = `${source}/${item.id}`;
    const known = state.items.find((i) => i.from === from);
    const copy = known ?? addItem(state, { ...pick(item), from, hook: 1, log: 1 }, now);
    return copy ? [{ id: item.id, copy, added: !known }] : [];
  });
  if (!pairs.length) return [];
  const drop = (copies) => { state.items = state.items.filter((i) => !copies.includes(i)); };
  saveState();
  try {
    return update(source, (old) => pairs.filter(({ id, copy, added }) => {
      const item = old.items.find((i) => i.id === id && isOpen(i));
      if (item) Object.assign(item, { state: 'moved', at: now, note });
      else if (added) drop([copy]); // closed or taken meanwhile
      return Boolean(item);
    }).map((p) => p.copy), { env, now, waitMs });
  } catch (e) {
    drop(pairs.filter((p) => p.added).map((p) => p.copy));
    saveState();
    throw e;
  }
}

/**
 * Move the open items of the session this one was forked or resumed from into `state`, keeping their state, when both
 * ran as the same app session and the earlier process has ended. A side fork is another app session, so it only gets
 * the hint to claim; so does a queue or host that records no app session.
 */
export function carryOver(state, file, env, now, saveState) {
  const from = state.parents?.[0];
  if (!from || state.carriedFrom === from || !state.app || !['claude', 'claude-code'].includes(env.DOCTRINE_HOST || 'claude')) return [];
  try {
    const other = readState(from, env);
    const open = other ? openItems(other) : [];
    if (!open.length || other.app !== state.app || !ended(from, state.session, env)) return [];
    // Items hold no other proof than the transcript: a launched session that copied nothing takes nothing.
    if (continuedFrom(file, state.session) !== from && !earlierSessions(file, state.session).includes(from)) return [];
    const moved = moveOver(state, from, open, {
      pick: ({ id, ...fields }) => fields, note: `to session ${state.session}: carried over, its process ended`, save: saveState, env, now,
    });
    if (moved.length === open.length) state.carriedFrom = from;
    return moved;
  } catch {
    return []; // the next hook tries again, and the hint to claim by hand stays
  }
}

/** Remember which app session this one runs as; the desktop app keeps it when a restart changes the session id. */
export function noteApp(state, env) {
  const app = str(env.CLAUDE_CODE_HOST_SESSION_ID);
  if (app) state.app = app;
}

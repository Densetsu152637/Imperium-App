// The `queue` commands of scripts/ledger.mjs: root records where each owner request stands.
import { str } from '../../hooks/lib/hook-io.mjs';
import { parseQueueArgs } from './argv.mjs';
import { addItem, enabled, isOpen, LIVE_MS, moveOver, openItems, otherQueues, readState, update } from './state.mjs';
import { oneLine } from './text.mjs';

const TEXT_MAX = 300;
const USAGE = `usage: ledger.mjs queue [--session <id>] [--host <host>] <command>
  list [--all] [--json]                 open items; --all adds closed ones and other sessions
  take <id> "<next step>"               working on it (also reopens a closed item)
  wait <id> <agent, task or event> | owner ["<note>"]
  done <id>[,<id>] "<evidence>"
  drop <id> "<owner's words>"           only the owner drops a request
  split <id> "<request>" "<request>"... one item per request
  add "<request>"                       an owner request the intake missed
  claim <session>/<id> --ended "<how you know that session ended>"`;

const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });
const usage = (message) => ({ ok: false, usage: true, error: message ? `${message}\n${USAGE}` : USAGE });

const set = (item, fields, now) => {
  for (const key of ['due', 'on', 'next', 'note']) delete item[key];
  Object.assign(item, fields, { at: now });
};

const row = (i) => {
  const detail = [i.on && `on ${i.on}`, i.due && `DUE: ${i.due}`, i.next && `next: ${i.next}`, i.note].filter(Boolean).join('; ');
  const full = i.rest ? `\n    full text: ${i.rest.replaceAll('\n', '\n    ')}` : '';
  return `${i.id} [${i.state}] ${new Date(i.created).toISOString().slice(0, 16)}Z ${i.text}${detail ? ` | ${detail}` : ''}${full}`;
};

function list(session, flags, env) {
  const state = session ? readState(session, env) : null;
  const items = state ? (flags.all ? state.items : openItems(state)) : [];
  const others = flags.all ? otherQueues(session, env) : [];
  const shown = ({ h, hook, log, kind, worked, ...rest }) => rest;
  if (flags.json) return ok(JSON.stringify({ session, items: items.map(shown), others: others.map((o) => ({ ...o, items: o.items.map(shown) })) }));
  const lines = items.length ? items.map(row) : ['no open owner requests in this session'];
  for (const o of others) {
    lines.push(`session ${o.session} (${o.cwd ?? 'folder unknown'}, last seen ${new Date(o.seen).toISOString().slice(0, 16)}Z), not yours:`, ...o.items.map((i) => `  ${row(i)}`));
  }
  return ok(lines.join('\n'));
}

const EDITS = {
  take: ([next]) => (next ? { state: 'active', next } : usage('take needs the next step')),
  wait: ([on, note]) => (on ? { state: 'waiting', on: on.toLowerCase() === 'owner' ? 'owner' : on, ...(note ? { note } : {}) } : usage('wait needs the agent, task or event, or owner')),
  done: ([note]) => (note ? { state: 'done', note } : usage('done needs its evidence')),
  drop: ([note]) => (note ? { state: 'dropped', note } : usage('drop needs the owner\'s words')),
};

function edit(name, ids, rest, change, now) {
  // The first text of `wait` is one word or phrase; everything else joins into a single text.
  const texts = (name === 'wait' ? [rest[0], rest.slice(1).join(' ')] : [rest.join(' ')]).map((t) => oneLine(t, TEXT_MAX));
  const fields = EDITS[name](texts);
  if (fields.ok === false) return fields;
  return change((state) => {
    const items = ids.map((id) => state.items.find((i) => i.id === id));
    if (items.includes(undefined)) return err(`no item ${ids[items.indexOf(undefined)]} in this session; see queue list, or pass --session`);
    const closed = items.find((i) => !isOpen(i) && name !== 'take');
    if (closed) return err(`${closed.id} is already ${closed.state}; take reopens it`);
    for (const item of items) set(item, fields, now);
    const left = openItems(state).length;
    return ok(`${ids.join(', ')} ${fields.state}; ${left} open`);
  });
}

function split(id, parts, change, now) {
  const texts = parts.map((t) => oneLine(t, TEXT_MAX)).filter(Boolean);
  if (texts.length < 2) return usage('split needs at least two requests, each quoted');
  return change((state) => {
    const item = state.items.find((i) => i.id === id);
    if (!item || !isOpen(item)) return err(`no open item ${id} in this session`);
    const made = texts.map((text) => addItem(state, { text, from: id, kind: 'request', hook: 1, log: 1 }, now));
    if (made.includes(null)) return err('the queue is full; close finished items first');
    set(item, { state: 'split', note: `into ${made.map((i) => i.id).join(', ')}` }, now);
    return ok(`${id} split: ${made.map((i) => `${i.id} "${oneLine(i.text, 40)}"`).join(', ')}`);
  });
}

/** The refusal for a session that may still work on its own items, or null. */
function liveError(session, flags, env, now) {
  const state = readState(session, env);
  if (!state || now - state.seen >= LIVE_MS || flags.ended) return null;
  return err(`session ${session} was seen in the last 24 hours and may be live; its items are its own. If it has ended, say how you know: --ended "<how>"`);
}

function claim(ref, flags, session, env, now) {
  const at = ref?.lastIndexOf('/') ?? -1;
  const [from, id] = [ref?.slice(0, at), ref?.slice(at + 1)];
  if (at < 1 || !id) return usage('claim needs <session>/<id>');
  if (from === session) return err('that item is already yours');
  const other = readState(from, env);
  if (!other) return err(`no queue for session ${from}`);
  const live = liveError(from, flags, env, now);
  if (live) return live;
  const item = other.items.find((i) => i.id === id && isOpen(i));
  if (!item) return err(`no open item ${id} in session ${from}`);
  const note = oneLine(`to session ${session}${flags.ended ? `: ${flags.ended}` : ''}`, TEXT_MAX);
  const pick = ({ text, h, mid, sent, rest }) => ({ text, h, mid, sent, ...(rest ? { rest } : {}), kind: 'request' });
  return update(session, (state, info) => {
    const [copy] = moveOver(state, from, [item], { pick, note, save: info.save, env, now, waitMs: 3000 });
    return copy ? ok(`claimed ${ref} as ${copy.id}`) : err(`${ref} was not claimed: it closed meanwhile, or this queue is full`);
  }, { env, now, waitMs: 3000 });
}

/** Run one queue command. Returns { ok, value } or { ok: false, error, usage? }. */
export function queueCommand(argv, { env: base = process.env, now = Date.now() } = {}) {
  const parsed = parseQueueArgs(argv);
  if (parsed.error) return usage(parsed.error);
  const { pos: [name, id, ...rest], flags } = parsed;
  const env = flags.host ? { ...base, DOCTRINE_HOST: flags.host } : base;
  if (!enabled(env)) return err('the request queue is switched off (requestQueue)');
  const own = str(env.CLAUDE_CODE_SESSION_ID) || str(env.CLAUDE_SESSION_ID) || str(env.CODEX_THREAD_ID);
  const session = str(flags.session) || own;
  if (!session && name !== 'list') return usage('no session id; pass --session <id>');
  const change = (fn) => update(session, fn, { env, now, waitMs: 3000 });
  try {
    if (name === 'list') return list(session, flags, env);
    const foreign = own && session !== own ? liveError(session, flags, env, now) : null;
    if (foreign) return foreign;
    if (name === 'claim') return claim(id, flags, session, env, now);
    if (name === 'add') {
      const text = oneLine([id, ...rest].filter(Boolean).join(' '), TEXT_MAX);
      if (!text) return usage('add needs the request');
      return change((state) => {
        const item = addItem(state, { text, kind: 'request', hook: 1, log: 1, by: 'root' }, now);
        return item ? ok(`added ${item.id}`) : err('the queue is full; close finished items first');
      });
    }
    if (!id) return usage();
    if (name === 'split') return split(id, rest, change, now);
    const key = name === 'dropped' ? 'drop' : name;
    if (!Object.hasOwn(EDITS, key)) return usage();
    return edit(key, id.split(',').filter(Boolean), rest, change, now);
  } catch (e) {
    return err(`the queue cannot be used: ${e.message}`);
  }
}

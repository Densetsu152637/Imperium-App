// Request queue behaviour behind the hooks: record owner messages, wake waiting items, hold the end of a turn.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pluginRoot, safeSegment, str } from '../../hooks/lib/hook-io.mjs';
import {
  addItem, carryOver, MAX_OPEN, CLOSED_DAYS, enabled, held, isOpen, lineage, LIVE_MS, noteApp, openItems, otherQueues, parentsOf, pruneFiles, readState, recordedBefore, update,
  waitLimitMs,
} from './state.mjs';
import { requestsOf } from './replies.mjs';
import { answersFully, hostPrompt, humanText, isStatusAsk, oneLine, overviewAnswers, ownerText } from './text.mjs';
import { readNew } from './transcript.mjs';

export const MAX_REFUSALS = 2;
const LINE_MAX = 420;
const NAMED = 8;
const REST_TOTAL = 256 * 1024;
const SAME_MESSAGE_MS = 6 * 3600 * 1000;
const FIRST_LOOK_MS = 5 * 60 * 1000;
const WAKE_TEXT = 20000;

/** The command that reaches this session's queue, as a shell on this host needs it. */
export function command(session, env = process.env, host = 'claude') {
  const script = path.join(pluginRoot(env), 'scripts', 'ledger.mjs').replaceAll('\\', '/');
  const other = ['claude', 'claude-code'].includes(host) ? '' : ` --host ${host}`;
  const own = env.CLAUDE_CODE_SESSION_ID === session ? '' : ` --session ${session}`;
  return `node "${script}" queue${other}${own}`;
}

/**
 * True for `claude -p` and SDK calls, whose output belongs to the calling program: items are recorded, but nothing is
 * said and no turn is held. A print run started from the desktop app inherits the app's entry point and is told by
 * the unattended flag; a desktop session that nobody watches has that flag too, but its transcript names senders.
 */
function printMode(state, env) {
  if (!['claude', 'claude-code'].includes(env.DOCTRINE_HOST || 'claude')) return false; // variables of an outer session
  return env.CLAUDE_CODE_ENTRYPOINT === 'sdk-cli' || (env.CLAUDE_CODE_SESSION_ATTENDED === '0' && !state?.named);
}

/** Open items of the sessions this one continues: [{ session, seen, items }]. */
const inherited = (parents, env) => lineage(parents, env)
  .map(({ session, state }) => ({ session, seen: state.seen, items: openItems(state) }))
  .filter((q) => q.items.length);

const countOf = (queues) => queues.reduce((n, q) => n + q.items.length, 0);

// ---- recording ----

const start = (text) => text.replace(/\W+/g, ' ').trim().slice(0, 60).toLowerCase();
const same = (item, h, text) => item.h === h || (item.text.length > 20 && start(item.text) === start(text));

const partsOf = (state, item) => (item.auto ? state.items.filter((i) => i.part && i.from === item.id) : []);
/** Nobody has set a state: the item, or each item the intake split it into, is still new. */
const untouched = (state, item) => (item.auto ? partsOf(state, item).every((i) => i.state === 'new') : item.state === 'new');

/** Note on an item and on its parts that the other source saw the message too. */
function mark(state, item, fields) {
  Object.assign(item, fields);
  for (const part of partsOf(state, item)) Object.assign(part, fields.log ? { log: 1 } : {}, fields.hook ? { hook: 1 } : {});
}

/** Remove the recorded messages that match, each with the items the intake split it into. */
function dropRecorded(state, match) {
  const gone = state.items.filter((i) => !i.part && match(i) && untouched(state, i));
  const all = new Set(gone.flatMap((i) => [i, ...partsOf(state, i)]));
  state.items = state.items.filter((i) => !all.has(i));
}

/**
 * The full texts that fit in the queue file, which must stay readable (1 MB). Those of finished items make room first;
 * one that still does not fit is replaced by a line that says so.
 */
function keepable(state, rest) {
  let used = [...rest, ...state.items.map((i) => i.rest)].reduce((sum, text) => sum + (text?.length ?? 0), 0);
  for (const item of state.items) {
    if (used <= REST_TOTAL) break;
    if (!item.rest || isOpen(item)) continue;
    used -= item.rest.length;
    delete item.rest;
  }
  return rest.map((text) => {
    if (!text || used <= REST_TOTAL) return text;
    used -= text.length;
    return 'not kept, the queue file is full: read the message';
  });
}

/**
 * Turn a new item that lists several requests into one item per request, closing the original as split. When the queue
 * has no room for all of them it stays whole. Returns the items that are now open for this message.
 */
function divide(state, item, parts, now) {
  if (!parts || openItems(state).length + parts.length - 1 > MAX_OPEN) return [item];
  Object.assign(item, { state: 'split', auto: 1 });
  const flags = Object.fromEntries(['hook', 'log', 'carried'].filter((k) => item[k]).map((k) => [k, item[k]]));
  const full = keepable(state, parts.rest ?? []);
  const made = parts.map((text, i) => {
    const rest = full[i];
    return addItem(state, { text, from: item.id, part: 1, kind: 'request', ...flags, ...(rest ? { rest } : {}) }, now);
  });
  item.note = `into ${ranges(made.map((i) => i.id))}`;
  return made;
}

/** Ids in a short form: a run of three or more becomes "q2-q9". */
function ranges(ids) {
  const runs = [];
  for (const id of ids) {
    const run = runs.at(-1);
    if (run && Number(id.slice(1)) === Number(run.at(-1).slice(1)) + 1) run.push(id);
    else runs.push([id]);
  }
  return runs.map((run) => (run.length > 2 ? `${run[0]}-${run.at(-1)}` : run.join(', '))).join(', ');
}

const listedIds = (items) => (items.some((i) => i.part) ? ranges(items.map((i) => i.id)) : items.map((i) => i.id).join(', '));

/** Record a message seen by `via` ('hook' or 'log'); the same message seen by the other one is matched, not doubled. */
function record(state, request, via, now, at = now, extra = {}) {
  const { h, text: short, kind, parts } = request;
  const other = via === 'hook' ? 'log' : 'hook';
  const twin = state.items.find((i) => !i.part && i[other] && !i[via] && same(i, h, short) && Math.abs(at - i.created) < SAME_MESSAGE_MS &&
    (via === 'log' || untouched(state, i)));
  if (twin) {
    mark(state, twin, { [via]: 1, ...extra });
    return [];
  }
  const item = addItem(state, { text: short, h, kind, [via]: 1, ...extra }, now);
  if (!item) {
    state.full = true;
    return [];
  }
  // An owner message may answer any open question to the owner.
  for (const i of state.items) if (i !== item && i.state === 'waiting' && i.on === 'owner') i.due ??= 'the owner wrote';
  return divide(state, item, parts, now);
}

/** Mark the item the hook recorded for exactly this request as confirmed. Returns whether there was one. */
function confirm(state, { h }, sent) {
  const item = state.items.find((i) => i.hook && !i.log && i.h === h);
  if (item) mark(state, item, { log: 1, ...sent });
  return Boolean(item);
}

function learn(state, text) {
  const known = hostPrompt(text);
  if (known.n < 20) return;
  state.known = state.known.filter((k) => k.h !== known.h || k.n !== known.n);
  state.known.push(known);
}

/** A scheduled prompt the hook took for the owner's: drop its items if nobody has worked on them. */
function withdraw(state, text) {
  for (const { h } of requestsOf(text)) {
    const found = state.items.find((item) => item.hook && !item.log && item.h === h && untouched(state, item));
    if (found) dropRecorded(state, (item) => item === found);
  }
}

const COMMON = /^(?:agent|task|event|result|report|review|session|message|build|check)s?$/i;

/** Mark items whose awaited agent, task or event is named in a host message as due. It never changes their state. */
export function wake(state, text, at = Infinity) {
  const hay = text.slice(0, WAKE_TEXT).toLowerCase();
  const names = (word) => {
    const at = hay.indexOf(word);
    return at >= 0 && !/[a-z0-9]/.test(hay[at - 1] ?? '') && !/[a-z0-9]/.test(hay[at + word.length] ?? '');
  };
  for (const item of state.items) {
    if (item.state !== 'waiting' || item.on === 'owner' || item.due || at < item.at) continue;
    const on = item.on.toLowerCase();
    const ids = on.split(/[\s,;()"']+/).filter((w) => w.length >= 5 && /\d/.test(w));
    if ((on.length >= 4 && !COMMON.test(on) && names(on)) || ids.some(names)) item.due = `${oneLine(item.on, 40)} reported`;
  }
}

const otherApp = (a, b) => Boolean(a.app && b.app && a.app !== b.app);

/**
 * What this session goes on from: { until }, the time up to which the hooks of the earlier sessions are known to have
 * read their transcript. Each queue keeps that as `read`, 0 until a read reaches the end; an older queue has only the
 * time of its last hook. A queue that never got that far is passed over for the one before it, and when none did,
 * the start of the earliest stands in. Null when no earlier queue has a transcript, and for a side fork, whose
 * original goes on and records its own messages: another app session, or one still running and not proven the same.
 */
function predecessor(state, env) {
  const queues = lineage(state.parents, env).map((q) => q.state).filter((q) => q.scan.file);
  const [near] = queues;
  if (!near || otherApp(near, state) || (!(near.app && near.app === state.app) && held(near.session, env))) return null;
  const line = queues.filter((q) => !otherApp(q, near));
  const done = line.find((q) => q.read ?? q.seen);
  return { until: done ? done.read ?? done.seen : line.at(-1).since };
}

/**
 * The oldest send time a message may have to be recorded from the transcript. The hooks of the sessions this one goes
 * on from cannot have recorded what was sent after their last complete read, however long ago. After the days a closed
 * item is kept, only what was sent after that read is taken, so that a pruned request does not come back.
 */
function oldest(state, earlier, now) {
  const own = state.since - FIRST_LOOK_MS;
  if (!earlier) return own;
  const slack = now - earlier.until < CLOSED_DAYS * 86400000 ? FIRST_LOOK_MS : 0;
  return Math.min(own, earlier.until - slack);
}

/** Apply the transcript's news. Returns { caught, added }: whether it was read to its end, and new items. */
function reconcile(state, input, now, env) {
  const file = str(input.transcript_path);
  const added = [];
  if (!file) return { caught: false, added };
  const earlier = predecessor(state, env);
  const since = oldest(state, earlier, now);
  let read;
  try {
    read = readNew(file, state.scan, Boolean(earlier));
  } catch {
    return { caught: false, added }; // the transcript is a second source; the hook still records
  }
  let before; // tells copied messages that an earlier session recorded; built for the first owner message only
  for (const event of read.events) {
    const copied = state.parents?.includes(event.session); // copied from the session this one continues
    if (copied && (event.who !== 'human' || !lineage([event.session], env).length)) continue;
    const sent = { ...(event.id ? { mid: event.id } : {}), sent: event.at };
    if (event.work) {
      for (const i of state.items) if (i.state === 'new' && i.log) i.worked = 1;
    } else if (event.who === 'human') {
      state.named = true;
      const text = humanText(event.text);
      if (!text || event.at < since) continue;
      // A status word alone is no new request. The whole text decides, before an excerpt drops what was pasted.
      const asks = isStatusAsk(text);
      for (const request of requestsOf(text)) {
        // It still confirms one the hook recorded beside an agent message, or the end of the turn withdraws that one.
        if (asks) {
          confirm(state, request, sent);
          continue;
        }
        before ??= recordedBefore(state.parents, env, same, SAME_MESSAGE_MS);
        if (before(request, event) || confirm(state, request, sent)) continue;
        added.push(...record(state, request, 'log', now, event.at, sent));
      }
    } else if (event.who === 'scheduled') {
      learn(state, event.text);
      withdraw(state, event.text);
    } else {
      // A message without a sender confirms what the hook recorded, but is no ground for a new item.
      const confirmed = event.who === 'unnamed' && requestsOf(humanText(event.text)).map((r) => confirm(state, r, sent)).some(Boolean);
      if (!confirmed) wake(state, event.text, event.at);
    }
  }
  if (read.caught) state.read = now;
  return { caught: read.caught, added };
}

// ---- what the model sees ----

const hours = (ms) => `${Math.round(ms / 360000) / 10} h`;

function status(item, now, limit) {
  const age = now - item.at;
  const late = age > limit ? `, OVERDUE ${hours(age)}` : '';
  if (item.state === 'waiting') return item.due ? `waiting, DUE: ${item.due}` : `waiting on ${oneLine(item.on, 40)}${late}`;
  if (item.state === 'active') return item.next ? `active${late}` : 'active without a next step';
  return item.state;
}

const urgency = (item, now, limit) => (item.state === 'new' ? 0 : item.due || now - item.at > limit ? 1 : 2);
const sorted = (state, now, limit) => [...openItems(state)].sort((a, b) => urgency(a, now, limit) - urgency(b, now, limit));

function promptLine(state, { added, missed, moved, between, cutShort, earlier }, now, limit, cmd) {
  const open = sorted(state, now, limit);
  const parts = [];
  const split = [...added, ...missed].some((i) => i.part) ? ' (a list, one item per request)' : '';
  if (added.length) parts.push(`recorded ${listedIds(added)}${split}.`);
  if (missed.length) parts.push(`caught up from the transcript: ${listedIds(missed)}, which a hook missed.`);
  else if (cutShort) parts.push('caught up after a hook was cut short.');
  if (moved.length) parts.push(`carried over from the ended session this one continues: ${moved.map((i) => i.id).join(', ')}.`);
  if (earlier.length) parts.push(`${countOf(earlier)} still open in the earlier session ${earlier[0].session}: ${cmd} list --all, then claim.`);
  if (state.closedByReply?.length) parts.push(`${state.closedByReply.join(', ')} closed as answered.`);
  if (between) parts.push('Text between the agent messages above may be the owner\'s; read it.');
  if (state.full) parts.push('The queue is full, so newer requests are NOT recorded; close finished items.');
  if (!open.length && !parts.length) return '';
  const more = open.length > NAMED ? `; +${open.length - NAMED} more` : '';
  if (open.length) parts.push(`Open ${open.length}: ${open.slice(0, NAMED).map((i) => `${i.id} ${status(i, now, limit)}`).join('; ')}${more}.`);
  const line = `Owner queue: ${parts.join(' ')}`;
  const fresh = [...added, ...missed];
  const plain = fresh.some((i) => i.kind === 'question') ? ' A lone question you answer in full closes by itself.' : '';
  const help = fresh.length ? `${plain} States: ${cmd} take|wait|done|split|list` : '';
  return line.length > LINE_MAX ? `${line.slice(0, LINE_MAX - 3)}...${help}` : line + help;
}

const DAMAGED = (file) => `Owner request queue was damaged and restarted empty; the old file is ${file}. Check recent owner messages for open requests.`;
const FAILED = (e) => `Owner request queue is unavailable (${oneLine(e?.message ?? e, 120)}); new requests may not be recorded. Track them by hand.`;

const SKIPPED = 'Owner request queue: hooks were cut short twice in a row, so older transcript text was passed over. Check recent owner messages for open requests.';

/** After two holders in a row died, pass over what is left of the transcript: it may be what stops them. */
function passOver(state, input, info) {
  if (!(info.cutShort >= 2)) return false;
  try {
    const file = str(input.transcript_path);
    state.scan = { file, at: fs.statSync(file).size };
  } catch { /* nothing to pass over */ }
  return true;
}

const warnedMark = (session) => path.join(os.tmpdir(), `doctrine-queue-${safeSegment(session)}.warned`);

/** True once per outage and six hours, so a queue that stays broken warns once and not on every prompt. */
function firstTime(session, now) {
  const mark = warnedMark(session);
  try {
    if (now - fs.statSync(mark).mtimeMs < SAME_MESSAGE_MS) return false;
  } catch { /* not warned yet */ }
  try {
    fs.writeFileSync(mark, '');
  } catch { /* then it warns again */ }
  return true;
}

/** UserPromptSubmit from root. Returns { line, warning }, both possibly ''. Throws nothing. */
export function onPrompt(input, env = process.env, { host = 'claude', now = Date.now() } = {}) {
  const session = str(input.session_id);
  if (!session || !enabled(env)) return { line: '', warning: '' };
  try {
    const seen = update(session, (state, info) => {
      // The first folder stays: a session is found again where it began, also after work in a worktree.
      state.cwd ??= str(input.cwd) || undefined;
      state.read ??= state.seen;
      state.seen = now;
      state.full = false;
      const first = info.isNew || !state.turn.prompts; // a session start may have made the queue
      state.parents ??= parentsOf(str(input.transcript_path), session);
      noteApp(state, env);
      const skipped = passOver(state, input, info);
      const { added: found } = reconcile(state, input, now, env);
      const moved = printMode(state, env) ? [] : carryOver(state, str(input.transcript_path), env, now, info.save);
      const prompt = str(input.prompt);
      const attached = !prompt.trim() && Array.isArray(input.attachments) && input.attachments.length;
      const owner = ownerText(attached ? '[attachment]' : prompt, state.known);
      const { text, between, carried } = owner;
      if (state.turn.ended !== false) state.turn = { ended: false, prompts: 0, refusals: 0 };
      state.turn.prompts += 1;
      // Answered by the overview: no request, and no message the other items are waiting for.
      const added = requestsOf(overviewAnswers(owner) ? '' : text).flatMap((r) => record(state, r, 'hook', now, now, carried ? { carried: 1 } : {}));
      // A fork's transcript already holds the prompt being submitted: the hook recorded that one, it was not missed.
      added.unshift(...found.filter((i) => i.hook));
      const missed = found.filter((i) => !i.hook);
      if (added.length || missed.length) state.turn.refusals = 0;
      if (carried) wake(state, prompt);
      if (printMode(state, env)) return { line: '', warning: '' };
      const limit = waitLimitMs(env);
      const earlier = inherited(state.parents, env).filter((q) => first || now - q.seen > limit);
      const facts = { added, missed, moved, between, cutShort: info.cutShort || state.cutNote, earlier };
      const line = promptLine(state, facts, now, limit, command(session, env, host));
      delete state.closedByReply;
      delete state.cutNote;
      return { line, warning: [info.damaged && DAMAGED(info.damaged), skipped && SKIPPED].filter(Boolean).join('\n') };
    }, { env, now });
    fs.rmSync(warnedMark(session), { force: true });
    return seen;
  } catch (e) {
    return { line: '', warning: firstTime(session, now) ? FAILED(e) : '' };
  }
}

// ---- the end of a turn ----

const unhandled = (item) => item.state === 'new' || (item.state === 'active' && !item.next);

/**
 * Close what the reply itself settled: thanks and greetings, or a pure question that was the only message of this
 * turn and the only open item, answered in full with lookups at most. The transcript must confirm all of it; any
 * doubt leaves the item open.
 */
function closeAnswered(state, input, caught, now) {
  // An item taken over from another session was not answered here, whatever this reply says.
  const fresh = state.items.filter((i) => i.state === 'new' && !i.from);
  const close = (item, note) => {
    Object.assign(item, { state: 'done', at: now, note });
    (state.closedByReply ??= []).push(item.id);
  };
  // "Great" may be the answer an item waits for, so it closes by itself only when nothing waits on the owner.
  const asked = state.items.some((i) => i.state === 'waiting' && i.on === 'owner');
  for (const i of fresh) if (i.kind === 'courtesy' && !asked) close(i, 'courtesy, no request (automatic)');
  const [only, ...others] = fresh.filter((i) => i.state === 'new');
  if (!only || others.length || openItems(state).length > 1 || only.kind !== 'question' || !only.log || only.worked || !caught) return;
  if (state.turn.prompts === 1 && answersFully(str(input.last_assistant_message))) close(only, 'answered in the reply (automatic)');
}

const listed = (items) => items.slice(0, NAMED).map((i) => `- ${i.id} (${i.state === 'new' ? 'new' : 'active, no next step'}): "${i.text}"`)
  .join('\n') + (items.length > NAMED ? `\n- and ${items.length - NAMED} more` : '');

/**
 * Drop an item taken from a prompt that also carried agent text when the transcript, read to its end, names no owner
 * message for it. Should the host write that message later, the next hook records it again.
 */
function withdrawUnconfirmed(state) {
  dropRecorded(state, (i) => i.carried && i.hook && !i.log);
}

function refusal(items, count, cmd, missed) {
  const id = items[0].id;
  return `DOCTRINE-QUEUE: this turn cannot end yet (${count} of ${MAX_REFUSALS}): these owner requests have no state.
${listed(items)}${missed.length ? `\nCaught up from the transcript: ${listedIds(missed)}, which a hook missed.` : ''}
Work on each now, or record where it stands, then tell the owner. A limit in an automated prompt ("one line if nothing changed") does not apply to them.
${cmd} take ${id} "<next step>"
or, after the same "queue": wait ${id} <agent, task or event> | wait ${id} owner | done ${id} "<evidence>" | drop ${id} "<owner's words>" | split ${id} "<request>" "<request>"`;
}

/** Stop from root. Returns the hook output or null. Throws nothing. */
export function onStop(input, env = process.env, { host = 'claude', now = Date.now() } = {}) {
  const session = str(input.session_id);
  if (!session || !enabled(env)) return null;
  try {
    return update(session, (state, info) => {
      state.read ??= state.seen;
      state.seen = now;
      if (info.cutShort) state.cutNote = 1;
      const skipped = passOver(state, input, info);
      const { caught, added: missed } = reconcile(state, input, now, env);
      if (caught && state.named) withdrawUnconfirmed(state);
      for (const cron of Array.isArray(input.session_crons) ? input.session_crons : []) if (str(cron?.prompt)) learn(state, cron.prompt);
      closeAnswered(state, input, caught, now);
      if (printMode(state, env)) {
        state.turn.ended = true;
        return null;
      }
      const items = state.items.filter(unhandled);
      // The host's flag tells a new turn. Until it has once been seen true it may be a constant, so it is not trusted.
      if (input.stop_hook_active === true) state.flagWorks = true;
      else if (state.flagWorks || state.turn.ended !== false) state.turn.refusals = 0;
      const refused = state.turn.refusals ?? 0;
      if (items.length && refused < MAX_REFUSALS) {
        const reason = refusal(items, refused + 1, command(session, env, host), missed);
        Object.assign(state.turn, { ended: false, refusals: refused + 1 });
        learn(state, reason); // some hosts submit the reason as a prompt
        return { decision: 'block', reason };
      }
      state.turn.ended = true;
      const notes = [];
      if (info.damaged) notes.push(DAMAGED(info.damaged));
      if (skipped) notes.push(SKIPPED);
      if (items.length) notes.push(`Not handled yet, although asked twice. Your requests that are still open:\n${listed(items)}`);
      return notes.length ? { systemMessage: notes.join('\n') } : null;
    }, { env, now });
  } catch {
    return null; // the next prompt reports it; a broken helper never holds the session
  }
}

// ---- start, resume and compaction ----

/**
 * Text for a session start: this session's open items first, then those of the session it continues, then a pointer to
 * other sessions of the folder. '' when none.
 */
export function startText(input, env = process.env, { host = 'claude', now = Date.now() } = {}) {
  const session = str(input?.session_id);
  if (!session || !enabled(env)) return '';
  pruneFiles(env, now);
  const cmd = command(session, env, host);
  const lines = [];
  let parents;
  const file = str(input.transcript_path);
  try {
    let state = readState(session, env);
    if (printMode(state, env)) return '';
    if (input.source !== 'compact' && (state?.parents ?? parentsOf(file, session))?.length) {
      state = update(session, (mine, info) => {
        mine.cwd ??= str(input.cwd) || undefined;
        mine.parents ??= parentsOf(file, session);
        noteApp(mine, env);
        carryOver(mine, file, env, now, info.save);
        return mine;
      }, { env, now });
    }
    parents = state?.parents;
    const open = state ? sorted(state, now, waitLimitMs(env)) : [];
    if (open.length) {
      lines.push(`Open owner requests of this session (${open.length}); handle these first (${cmd} list):`);
      for (const i of open.slice(0, NAMED)) lines.push(`- ${i.id} ${status(i, now, waitLimitMs(env))}: ${oneLine(i.text, 90)}${i.next ? ` | next: ${oneLine(i.next, 60)}` : ''}`);
      if (open.length > NAMED) lines.push(`- and ${open.length - NAMED} more`);
    }
  } catch {
    lines.push('The owner request queue of this session cannot be read; check recent owner messages for open requests.');
  }
  const earlier = inherited(parents ?? parentsOf(file, session), env);
  if (earlier.length) {
    lines.push(`Open owner requests of the earlier session this one continues (${countOf(earlier)}). Take each over with ${cmd} claim <session>/<id> --ended "<how you know that session ended>", unless it still runs:`);
    const all = earlier.flatMap((q) => q.items.map((i) => `- ${q.session}/${i.id} ${i.state}: ${oneLine(i.text, 90)}`));
    lines.push(...all.slice(0, NAMED), ...(all.length > NAMED ? [`- and ${all.length - NAMED} more`] : []));
  }
  const cwd = str(input.cwd);
  const others = otherQueues(session, env).filter((q) => q.cwd === cwd && !earlier.some((e) => e.session === q.session) && now - q.seen < 14 * LIVE_MS);
  if (others.length) {
    lines.push(`${countOf(others)} open owner request(s) belong to ${others.length} other session(s) in this folder. They are not yours; claim one only if that session has ended (${cmd} list --all).`);
  }
  return lines.join('\n');
}

/** Open items as compaction instructions, at most `max` characters. '' when none. */
export function compactText(session, env = process.env, max = 700) {
  try {
    const state = session && enabled(env) ? readState(session, env) : null;
    const open = state ? state.items.filter(isOpen) : [];
    if (!open.length) return '';
    const text = `Open owner requests, keep each with its id: ${open.map((i) => `${i.id} [${i.state}] ${oneLine(i.text, 80)}`).join('; ')}`;
    return text.length > max ? `${text.slice(0, max - 3)}...` : text;
  } catch {
    return '';
  }
}

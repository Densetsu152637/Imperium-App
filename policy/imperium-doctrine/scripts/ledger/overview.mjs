// The status overview, built only when the owner asks: from the request queue, the work ledger, plan claims and the
// writer registry on this machine. Read-only, no network. Every open item is listed or counted.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { dataDir } from '../hooks/lib/data-dir.mjs';
import { str } from '../hooks/lib/hook-io.mjs';
import { activeClaims, SUSPECT_MS } from '../plan/claims.mjs';
import { enabled, isOpen, otherQueues, readState, waitLimitMs } from './queue/state.mjs';
import { oneLine, overviewAnswers, ownerText } from './queue/text.mjs';
import { isOpen as ledgerOpen, loadBoard } from './store.mjs';

const ROWS = 6;
const HOUR = 3600 * 1000;
const DAY = 24 * HOUR;
const NEXT_PAGE = 'If the output names a next page, run that command too, until the last page, and reply with all pages.';

const millis = (at) => (typeof at === 'number' ? at : Date.parse(at));

function age(at, now) {
  const ms = now - millis(at);
  if (!(ms > -5 * 60000) || at === 0) return 'age unknown';
  if (ms < 2 * 60000) return 'just now';
  if (ms < 2 * HOUR) return `${Math.round(ms / 60000)} min ago`;
  return ms < 2 * DAY ? `${Math.round(ms / HOUR)} h ago` : `${Math.round(ms / DAY)} days ago`;
}

/** One row: its text, and its time so that each section can show the newest first. A caller that cut its parts itself raises `cap`. */
const line = (what, how, next, at, now, cap = 90) => ({ at: millis(at) || 0, text: `- ${oneLine(what, 100)}: ${oneLine(how, cap)} (${age(at, now)}). Next: ${oneLine(next, 90)}` });
/** For `how` built from a link and blockers: each part is already cut, so the row is not. */
const WHOLE = 1000;

/**
 * Where "Done since" starts: `{ at, said }`, with `said` false when no message is on record and `at` is 24 hours back.
 * As text (`<ms>` or `day-<ms>`) it goes into the full-list and next-page commands: asking for the full list is itself
 * a new message, which must not move the start past the rows that the overview counted.
 */
export function parseSince(text) {
  const m = /^(day-)?(\d+)$/.exec(text ?? '');
  return m ? { at: Number(m[2]), said: !m[1] } : null;
}
const sinceText = (since) => `${since.said ? '' : 'day-'}${since.at}`;
const lastDay = (now) => ({ at: now - DAY, said: false });

/** The shell command that prints the overview again, or one page of it. */
export function statusCommand({ all, host, session, since, page, asOf }) {
  const script = fileURLToPath(new URL('../ledger.mjs', import.meta.url));
  return `node "${script}" status${all ? ' --all' : ''}${host ? ` --host ${host}` : ''}${session ? ` --session ${session}` : ''}${since ? ` --since ${since}` : ''}${page ? ` --page ${page} --as-of ${asOf}` : ''}`;
}

function queueRows(session, env, now, add, from) {
  const state = readState(session, env);
  // The owner's own messages; copies made by split or claim and requests root added are not new messages.
  const said = (state?.items ?? []).filter((i) => !i.from && !i.by && i.kind !== 'courtesy').map((i) => i.sent ?? i.created);
  const since = from ?? (said.length ? { at: Math.max(...said), said: true } : lastDay(now));
  for (const i of state?.items ?? []) {
    const old = now - i.at > waitLimitMs(env);
    if (!isOpen(i)) {
      // A thank-you is closed by itself: no finished work to report.
      if (i.kind !== 'courtesy' && (i.state === 'done' || i.state === 'dropped') && i.at >= since.at) {
        add('done', line(i.text, i.state === 'done' ? i.note || 'finished' : `dropped: ${i.note ?? 'on your word'}`, 'nothing needed', i.at, now));
      }
    } else if (i.state === 'new') add('new', line(i.text, 'recorded, no work noted yet', 'I take it up', i.created, now));
    else if (i.state === 'active') {
      add(old ? 'stuck' : 'running', line(i.text, old ? 'taken up, no movement since' : 'being worked on', i.next || 'decide the next step', i.at, now));
    } else if (i.on === 'owner') add('owner', line(i.text, 'waiting for your answer', i.note ? `answer: ${i.note}` : 'reply with your answer', i.at, now));
    else if (i.due) add('stuck', line(i.text, `${i.due}, result not picked up`, 'I pick up the result', i.at, now));
    else add(old ? 'stuck' : 'running', line(i.text, `waiting for ${i.on}`, old ? 'check whether it is still running' : 'wait for its report', i.at, now));
  }
  const others = otherQueues(session, env);
  const count = others.reduce((n, q) => n + q.items.length, 0);
  const notes = count ? [`${count} open request(s) of yours belong to ${others.length} other session(s) and are not listed above; ask there.`] : [];
  return { since, notes };
}

const LEDGER_STATE = { queued: 'not started', running: 'running', blocked: 'blocked', 'in-review': 'in review', ci: 'waiting for automated checks', merged: 'merged', done: 'finished', dropped: 'dropped' };

function ledgerRows(env, now, since, add) {
  const dir = path.join(dataDir(env), 'ledger');
  // loadBoard takes an unreadable log for an empty one; read it here so that the failure is named.
  try {
    fs.readFileSync(path.join(dir, 'events.jsonl'));
  } catch (e) {
    if (e.code !== 'ENOENT') throw e;
  }
  const board = loadBoard(dir);
  if (!board.ok) throw new Error(board.error);
  for (const i of board.value.values()) {
    const what = `${i.title || i.next || 'untitled task'}${i.repo ? ` [${i.repo}]` : ''}`;
    // The link and the blockers are what the row is about: the cap falls on the other parts, never on them.
    const pr = i.pr ? `, pull request ${oneLine(i.pr, 300)} as last recorded` : '';
    const state = LEDGER_STATE[i.state] ?? i.state;
    if (!ledgerOpen(i)) {
      const outcome = i.outcome ? `: ${oneLine(i.outcome)}` : '';
      if (Date.parse(i.closedAt) >= since.at) add('done', line(what, `${state}${pr}${outcome}`, 'nothing needed', i.closedAt, now, WHOLE));
    } else if (i.owner === 'user') add('owner', line(what, `${state}${pr}`, i.next || 'tell me how to go on', i.updatedAt, now, WHOLE));
    else if (i.state === 'blocked' || i.blockers.length) {
      // The ledger keeps a blocker after it closes; say so, or the row contradicts the finished list.
      const blockers = i.blockers.map((b) => {
        const item = board.value.get(b);
        const closed = item && !ledgerOpen(item);
        return { closed, name: `${item?.title || b}${closed ? ` (${LEDGER_STATE[item.state] ?? item.state})` : ''}` };
      });
      const waits = blockers.length ? `, waiting for ${oneLine(blockers.map((b) => b.name).join(', '), 200)}` : '';
      const freed = blockers.length > 0 && blockers.every((b) => b.closed);
      add('stuck', line(what, `${state}${waits}${pr}`, freed ? 'resume it' : i.next || 'clear what blocks it', i.updatedAt, now, WHOLE));
    } else if (i.state === 'queued') add('new', line(what, `${state}${pr}`, i.next || 'start it', i.updatedAt, now, WHOLE));
    else if (now - Date.parse(i.updatedAt) > DAY) add('stuck', line(what, `${state}${pr}, no update since`, i.next || 'check whether it still runs', i.updatedAt, now, WHOLE));
    else add('running', line(what, `${state}${pr}`, i.next || 'wait for its report', i.updatedAt, now, WHOLE));
  }
}

/** Open a database that another program owns, read-only; node:sqlite is loaded only when somebody asks. */
function readDb(file, read) {
  const { DatabaseSync } = process.getBuiltinModule('node:sqlite');
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    return read(db);
  } finally {
    db.close();
  }
}

function claimRows(env, now, add) {
  const dir = env.IMPERIUM_PLAN_STATE_DIR || path.join(os.homedir(), '.imperium-tools', 'plan-state');
  if (!fs.existsSync(dir)) return;
  let unread = 0;
  for (const name of fs.readdirSync(dir).filter((n) => /^[0-9a-f]{32}\.sqlite$/.test(n))) {
    try {
      for (const c of readDb(path.join(dir, name), activeClaims)) {
        const what = `Roadmap task ${c.node}`;
        const pr = c.announced_pr;
        const how = `reserved by ${c.holder} on branch ${c.branch}`;
        const quiet = now - Date.parse(c.renewed_at) > SUSPECT_MS;
        const next = pr ? 'wait for its checks and merge' : quiet ? 'check whether someone still works on it' : 'wait for its pull request';
        // The link leads: a long holder or branch name is cut off, never the pull request.
        const full = `${pr ? `pull request ${oneLine(pr, 300)} as last recorded, ` : ''}${oneLine(`${how}${quiet ? ', no sign of work since' : ''}`)}`;
        add(quiet ? 'stuck' : 'running', line(what, full, next, c.renewed_at, now, WHOLE));
      }
    } catch {
      unread++;
    }
  }
  if (unread) throw new Error(`${unread} plan store(s) unreadable`);
}

function writerRows(session, env, now, add) {
  const file = path.join(dataDir(env), 'writer-registry.sqlite');
  if (!fs.existsSync(file)) return;
  const rows = readDb(file, (db) => db.prepare("SELECT profile, repo, updated_at FROM writers WHERE parent = ? AND phase <> 'stopped'").all(session));
  for (const w of rows) {
    const old = now - w.updated_at > 6 * HOUR;
    add(old ? 'stuck' : 'running', line(`Background worker (${w.profile}) in ${path.basename(w.repo)}`, old ? 'no report since it was last seen' : 'started, no report yet',
      old ? 'check that it is still running' : 'wait for its report', w.updated_at, now));
  }
}

const SECTIONS = [['done', 'Done since your last message'], ['running', 'Running'], ['stuck', 'Stuck'], ['owner', 'Waiting for you'], ['new', 'Not started']];

/**
 * The overview for one session: `{ text, since, hidden }`, where `since` is the start used, as text, and `hidden` says
 * that rows were only counted. A source that cannot be read is named, never silently left out.
 * `from` is the `since` text of an earlier overview, for its full list and its later pages.
 */
export function report(session, env = process.env, now = Date.now(), { all = false, from } = {}) {
  const rows = Object.fromEntries(SECTIONS.map(([key]) => [key, []]));
  const add = (key, row) => rows[key].push(row);
  const notes = [];
  let since = parseSince(from);
  const source = (name, read) => {
    try {
      read();
    } catch {
      notes.push(`Could not read ${name}; the list may be incomplete.`);
    }
  };
  if (session && enabled(env)) {
    source('the list of your requests', () => {
      const queue = queueRows(session, env, now, add, since);
      since = queue.since;
      notes.push(...queue.notes);
    });
  } else notes.push('Your requests are not included: they are not being recorded here.');
  since ??= lastDay(now);
  source('the work ledger', () => ledgerRows(env, now, since, add));
  source('the roadmap task reservations', () => claimRows(env, now, add));
  source('the list of background workers', () => writerRows(session, env, now, add));
  let hidden = false;
  const out = ['Status, from the records on this computer. Nothing was checked over the network; each entry says how old it is.'];
  for (const [key, title] of SECTIONS) {
    const list = rows[key].sort((a, b) => b.at - a.at).map((r) => r.text);
    const shown = all ? list.length : ROWS;
    if (key === 'new' && !list.length) continue;
    const head = key === 'done' ? `${title} (${since.said ? `sent ${age(since.at, now)}` : 'not on record, showing the last 24 hours'})` : title;
    out.push('', `${head}: ${list.length || 'nothing'}`, ...list.slice(0, shown));
    if (list.length > shown) {
      hidden = true;
      out.push(`- and ${list.length - shown} more not shown; ask for the full list`);
    }
  }
  if (notes.length) out.push('', ...notes);
  return { text: out.join('\n'), since: sinceText(since), hidden };
}

/** The overview text alone. */
export const overview = (...args) => report(...args).text;

/** For UserPromptSubmit: the instruction and overview when the owner typed only a status word or the command, else ''. */
export function statusAnswer(input, env = process.env, now = Date.now(), host = 'claude') {
  const session = str(input?.session_id);
  if (env.CLAUDE_CODE_ENTRYPOINT === 'sdk-cli') return '';
  if (!overviewAnswers(ownerText(input?.prompt))) return '';
  // Another host keeps its records elsewhere, and its shell does not say which host it is.
  const other = ['claude', 'claude-code'].includes(host) ? '' : host;
  const got = report(session, env, now);
  const full = statusCommand({ all: true, host: other, session, since: got.since });
  return `The owner asked for the status. Reply with this overview: keep every line, but say internal ids or codes in plain words (translate if they write in another language); add nothing else from memory. Run nothing to build this answer; then carry on with any work already under way. Only background work of yours that it does not list: add one line each in the same form. Only if they then ask for the full list, run: ${full}\n${NEXT_PAGE}\n\n${got.text}`;
}

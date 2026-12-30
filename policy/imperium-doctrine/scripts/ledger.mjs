#!/usr/bin/env node
// Persistent work ledger: tasks that outlive sessions, shared by every session on the machine.
//
//   node scripts/ledger.mjs add <id> repo=<r> title=<t> [kind= state= owner= next= branch= worktree= pr= agents=a;b reports= blockers=]
//   node scripts/ledger.mjs set <id> [--claim] key=value...   (--claim moves the item to this session)
//   node scripts/ledger.mjs note <id> <text>
//   node scripts/ledger.mjs close <id> merged|done|dropped [text]   (an owner request, kind=request, needs the text)
//   node scripts/ledger.mjs board [--repo r] [--state s] [--mine] [--all] [--json]
//   node scripts/ledger.mjs next [--mine]
//   node scripts/ledger.mjs prune
//   node scripts/ledger.mjs status [--all] [--host h] [--since t] [--page n] (the owner's overview, see ledger/overview.mjs; --all: every row)
//   node scripts/ledger.mjs queue list|take|wait|done|drop|split|add|claim ...   (owner requests, see ledger/queue/commands.mjs)
//
// Data: ${CLAUDE_PLUGIN_DATA}/ledger/ (events.jsonl is the truth, board.json a cache). Session id: --session or
// CLAUDE_SESSION_ID or CLAUDE_CODE_SESSION_ID (Claude Code's shell). Exit 0 on success, 1 on an error, 2 on a usage
// error. No error escapes as a throw.
import path from 'node:path';
import { dataDir, isMain, str } from './hooks/lib/hook-io.mjs';
import { CLOSED, REQUEST, append, checkText, err, isOpen, loadBoard, ok, parseFields, prune } from './ledger/store.mjs';
import { DEFAULT_CAPTURE_BYTES, trimThreshold } from './context/core.mjs';
import { parseSince, report, statusCommand } from './ledger/overview.mjs';
import { queueCommand } from './ledger/queue/commands.mjs';
import { actionable, NEXT_ROWS, renderBoard, select } from './ledger/view.mjs';

const USAGE = 'usage: ledger.mjs add|set|note|close|board|next|status|prune|queue ... (see the header of scripts/ledger.mjs)';
const NEEDS_SESSION = 'needs a session id (--session, CLAUDE_SESSION_ID or CLAUDE_CODE_SESSION_ID)';

/** The ledger folder for an environment. */
export const ledgerDir = (env = process.env) => path.join(dataDir(env), 'ledger');

/** Split argv into positionals and --flags (a flag takes a value when it is --repo, --state, --session or --host). */
export function parseArgv(argv) {
  const pos = [];
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--repo' || a === '--state' || a === '--session' || a === '--host' || a === '--page' || a === '--as-of' || a === '--since') {
      if (!argv[i + 1]) return err(`${a} needs a value`);
      flags[a.slice(2)] = argv[++i];
    } else if (a === '--mine' || a === '--claim' || a === '--all' || a === '--json') flags[a.slice(2)] = true;
    else if (a.startsWith('--')) return err(`unknown flag ${a}`);
    else pos.push(a);
  }
  return ok({ pos, flags });
}

const idCheck = (id) => (/^[A-Za-z0-9][A-Za-z0-9._/-]{0,59}$/.test(id ?? '') ? ok(id) : err('give an item id (letters, digits, . _ / -; at most 60 characters)'));

// Room left on a page for a runtime warning on stderr, which the output hook counts with the page.
const PAGE_SPARE = 600;

/**
 * One page of the overview for the shell: a longer result would be cut by the output hook before the reader saw it.
 * `next(n)` gives the command for page n. Null when there is no such page.
 */
function overviewPage(text, number, next, env = process.env) {
  const limit = Math.max(1000, Math.min(DEFAULT_CAPTURE_BYTES, trimThreshold(env) || DEFAULT_CAPTURE_BYTES) - PAGE_SPARE);
  if (Buffer.byteLength(text) <= limit) return number === 1 ? text : null;
  const room = limit - Buffer.byteLength(next(999)) - 80;
  const pages = [[]];
  let used = 0;
  for (const row of text.split('\n')) {
    const size = Buffer.byteLength(row) + 1;
    if (used && used + size > room) {
      pages.push([]);
      used = 0;
    }
    pages.at(-1).push(row);
    used += size;
  }
  if (number > pages.length) return null;
  const foot = number < pages.length ? `Page ${number} of ${pages.length}, more follows. Next page: ${next(number + 1)}` : `Page ${number} of ${pages.length}, the last.`;
  return `${pages[number - 1].join('\n')}\n\n${foot}`;
}

/** Run one command. Returns Result of the output text. opts: { env, now }. */
export function run(argv, opts = {}) {
  const env = opts.env ?? process.env;
  const now = opts.now ?? new Date(env.DOCTRINE_LEDGER_NOW || Date.now());
  if (argv[0] === 'queue') return queueCommand(argv.slice(1), { env, now: now.getTime() });
  const parsed = parseArgv(argv);
  if (!parsed.ok) return parsed;
  const { pos, flags } = parsed.value;
  const [cmd, id, ...rest] = pos;
  const stray = ['host', 'page', 'as-of', 'since'].find((f) => flags[f] && cmd !== 'status');
  if (stray) return { ok: false, error: `unknown flag --${stray}`, usage: true };
  const dir = ledgerDir(env);
  const session = str(flags.session) || str(env.CLAUDE_SESSION_ID) || str(env.CLAUDE_CODE_SESSION_ID);
  const usage = (m) => ({ ok: false, error: m ?? USAGE, usage: true });

  if (cmd === 'add' || cmd === 'set') {
    const good = idCheck(id);
    if (!good.ok) return usage(good.error);
    const fields = parseFields(rest);
    if (!fields.ok) return fields;
    if (cmd === 'add') {
      if (!fields.value.repo || !fields.value.title) return usage('add needs repo=<r> and title=<t>');
      prune(dir, now); // keeps the log small: archives items closed over 14 days ago (best effort)
      const made = append(dir, { ev: 'create', id, session, fields: fields.value }, (items) => (items.has(id) && isOpen(items.get(id)) ? err(`${id} already exists and is open; use set`) : ok(null)), now);
      return made.ok ? ok(`added ${id}`) : made;
    }
    if (flags.claim && !session) return usage(`--claim ${NEEDS_SESSION}`);
    if (Object.keys(fields.value).length === 0 && !flags.claim) return usage('set needs at least one key=value or --claim');
    if (fields.value.state && CLOSED.includes(fields.value.state)) return usage('use close to finish an item');
    const set = append(dir, { ev: 'update', id, session, fields: fields.value, ...(flags.claim ? { claim: true } : {}) }, (items) => (items.has(id) ? ok(null) : err(`no item ${id}`)), now);
    return set.ok ? ok(`updated ${id}`) : set;
  }
  if (cmd === 'note') {
    const good = idCheck(id);
    if (!good.ok) return usage(good.error);
    const text = checkText(rest.join(' '));
    if (!text.ok) return text;
    if (!text.value) return usage('note needs text');
    const noted = append(dir, { ev: 'note', id, session, text: text.value }, (items) => (items.has(id) ? ok(null) : err(`no item ${id}`)), now);
    return noted.ok ? ok(`noted ${id}`) : noted;
  }
  if (cmd === 'close') {
    const good = idCheck(id);
    if (!good.ok) return usage(good.error);
    if (!CLOSED.includes(rest[0])) return usage(`close needs an outcome: ${CLOSED.join(' or ')}`);
    const text = checkText(rest.slice(1).join(' '));
    if (!text.ok) return text;
    const closed = append(dir, { ev: 'close', id, session, outcome: rest[0], text: text.value }, (items) => {
      if (!items.has(id)) return err(`no item ${id}`);
      return items.get(id).kind === REQUEST && !text.value ? err(`${id} is an owner request; close it with its evidence or the owner's word`) : ok(null);
    }, now);
    return closed.ok ? ok(`closed ${id} as ${rest[0]}`) : closed;
  }
  if (cmd === 'status') {
    const own = flags.host ? { ...env, DOCTRINE_HOST: flags.host } : env;
    // A later page is built for the time of the first, so that ages do not move rows between pages.
    const at = Number(flags['as-of']) || now.getTime();
    const number = Number(flags.page ?? 1);
    if (!Number.isInteger(number) || number < 1) return usage('--page takes a number from 1');
    if (flags.since && !parseSince(flags.since)) return usage('--since takes the value that the overview printed');
    const view = report(session, own, at, { all: flags.all, from: flags.since });
    const command = { host: flags.host, session, since: view.since };
    const next = (n) => statusCommand({ ...command, all: flags.all, page: n, asOf: at });
    const full = view.hidden && !flags.all ? `\n\nCommand for the full list: ${statusCommand({ ...command, all: true })}` : '';
    const got = overviewPage(view.text + full, number, next, own);
    return got === null ? usage(`there is no page ${number}; start again without --page`) : ok(got);
  }
  if (cmd === 'board' || cmd === 'next') {
    const board = loadBoard(dir);
    if (!board.ok) return board;
    if (flags.mine && !session) return usage(`--mine ${NEEDS_SESSION}`);
    const mine = flags.mine ? session : '';
    if (cmd === 'next') {
      const list = actionable(board.value, mine).slice(0, NEXT_ROWS);
      return ok(list.length ? renderBoard(list, NEXT_ROWS) : 'nothing actionable for root');
    }
    const list = select(board.value, { repo: flags.repo, state: flags.state, session: mine, all: flags.all });
    const warn = board.value.skipped ? `
warning: skipped ${board.value.skipped} malformed event(s) in the log` : '';
    return ok(flags.json ? JSON.stringify(list) : renderBoard(list) + warn);
  }
  if (cmd === 'prune') {
    const done = prune(dir, now);
    return done.ok ? ok(`archived ${done.value.archived} item(s)`) : done;
  }
  return usage();
}

/** CLI entry: prints the output or the message and returns the exit code. */
export function main(argv, opts = {}) {
  let result;
  try {
    result = run(argv, opts);
  } catch (e) {
    result = err(e instanceof Error ? e.message : String(e));
  }
  if (result.ok) {
    process.stdout.write(`${result.value}\n`);
    return 0;
  }
  process.stderr.write(`ledger: ${result.error}\n`);
  return result.usage ? 2 : 1;
}

if (isMain(import.meta.url)) process.exitCode = main(process.argv.slice(2));

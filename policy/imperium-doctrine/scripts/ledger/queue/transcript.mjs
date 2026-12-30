// Reads what the host appended to a Claude Code transcript since the last hook, as the authority on who sent what.
// Each record names its sender (origin.kind). Messages absorbed in the middle of a turn are queued_command
// attachments; others are user records. Shapes observed on Claude Code 2.1.335 to 2.1.354; unknown ones are ignored.
import fs from 'node:fs';

const FIRST_LOOK_BYTES = 1024 * 1024;
const BACK_BYTES = 32 * 1024 * 1024;
const CHUNK_BYTES = 4 * 1024 * 1024;
const TIME_LIMIT_MS = 80;
// Tools that only look something up or arrange the view. Any other tool counts as work done for a request.
const LOOKUPS = /^(?:Read|Grep|Glob|LSP|WebFetch|WebSearch|ToolSearch|NotebookRead|ListAgents|CronList|ListSkills|mcp__ccd_turn__wrap_up)$/;
const QUEUE_COMMAND = /^node "?[^"&|;\n]*ledger\.mjs"? queue [^&|;\n]*$/;

const plain = (content) => {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.filter((b) => b?.type === 'text' && typeof b.text === 'string').map((b) => b.text).join('\n');
};

function sender(record, holder) {
  const kind = holder.origin?.kind;
  if (kind === 'human') return 'human';
  if (kind) return 'host';
  // A scheduled prompt has no origin. Only the host sets these two fields together.
  if (record.type === 'user' && record.isMeta === true && record.promptSource === 'system') return 'scheduled';
  // A print-mode prompt and a CI event both come without a sender.
  if (record.type === 'user' && record.isMeta !== true && record.promptSource) return 'unnamed';
  return record.type === 'attachment' || record.promptSource ? 'host' : null;
}

/** One transcript line as an event: { who: 'human'|'host'|'scheduled'|'unnamed', text, session, at } or { work: true }; null for the rest. */
export function readRecord(line) {
  const candidate = line.includes('"tool_use"') || line.includes('"queued_command"') || line.includes('"promptSource":"') || line.includes('"origin":{');
  if (!candidate) return null;
  let r;
  try {
    r = JSON.parse(line);
  } catch {
    return null;
  }
  if (!r || r.isSidechain === true) return null;
  if (r.type === 'assistant') {
    const uses = Array.isArray(r.message?.content) ? r.message.content.filter((b) => b?.type === 'tool_use') : [];
    return uses.some((b) => !LOOKUPS.test(b.name) && !QUEUE_COMMAND.test(b.input?.command)) ? { work: true } : null;
  }
  const queued = r.type === 'attachment' && r.attachment?.type === 'queued_command';
  if (!queued && r.type !== 'user') return null;
  const holder = queued ? r.attachment : r;
  const who = sender(r, holder);
  if (!who) return null;
  const content = queued ? holder.prompt : r.message?.content;
  const images = Array.isArray(content) && content.some((b) => b?.type === 'image' || b?.type === 'document');
  return { who, text: plain(content) || (images ? '[attachment]' : ''), id: r.uuid, session: r.sessionId, at: Date.parse(holder.timestamp ?? r.timestamp) || 0 };
}

/**
 * The session a fork or resume continues when the host rewrites the copied records to the new id: the transcript's
 * derived-from record then names one session both as the one forked or resumed and as the one that started this one.
 */
export function continuedFrom(file, session) {
  let fd;
  try {
    fd = fs.openSync(file, 'r');
    const buffer = Buffer.allocUnsafe(Math.min(fs.fstatSync(fd).size, FIRST_LOOK_BYTES));
    const head = buffer.toString('utf8', 0, fs.readSync(fd, buffer, 0, buffer.length, 0));
    const line = head.split('\n').findLast((l) => l.startsWith('{"type":"derived-from"') && l.trimEnd().endsWith('}'));
    const list = line ? JSON.parse(line).sessions : [];
    const parent = list.findLast((s) => s?.via === 'launch' && s.started === session)?.id;
    const copied = list.some((s) => s?.id === parent && (s.via === 'fork' || s.via === 'resume'));
    return copied && typeof parent === 'string' && parent !== session ? parent : null;
  } catch {
    return null; // no transcript or no readable record: nothing is proven
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

/**
 * The sessions a fork or resumed copy continues: the one whose records stand just before this session's own, and the
 * one that began the file. A copied transcript keeps the old records under their old session id. [] when none.
 */
export function earlierSessions(file, session) {
  const found = new Set();
  let fd;
  try {
    fd = fs.openSync(file, 'r');
    const { size } = fs.fstatSync(fd);
    const read = (from, to) => {
      const buffer = Buffer.allocUnsafe(to - from);
      return buffer.toString('latin1', 0, fs.readSync(fd, buffer, 0, buffer.length, from));
    };
    // Unescaped quotes occur only in the record itself, never inside message text.
    const ids = (text) => [...text.matchAll(/"sessionId":"([\w-]{1,80})"/g)].map((m) => m[1]).filter((id) => id !== session);
    for (let end = size; end > 0 && size - end < BACK_BYTES; end -= FIRST_LOOK_BYTES) {
      const last = ids(read(Math.max(0, end - FIRST_LOOK_BYTES), Math.min(size, end + 100))).at(-1);
      if (last) {
        found.add(last);
        break;
      }
    }
    const [first] = ids(read(0, Math.min(size, FIRST_LOOK_BYTES)));
    if (first) found.add(first);
  } catch { /* no transcript yet, or not readable: nothing to continue */ } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
  return [...found];
}

/**
 * Events since the stored position; moves scan.at past the last complete line. `caught` is false when the time limit
 * ended the read early. Throws on a read error other than a missing file. The first look takes the end of the file,
 * much more of it when the session goes on from another: a missed message may have a long turn after it.
 */
export function readNew(file, scan, continued = false) {
  const events = [];
  let fd;
  try {
    fd = fs.openSync(file, 'r');
  } catch (e) {
    if (e.code !== 'ENOENT') throw e;
    // The first prompt of a session comes before its transcript, which is then read from its start.
    Object.assign(scan, { file, at: 0 });
    return { events, caught: false };
  }
  try {
    const { size } = fs.fstatSync(fd);
    let skipPartial = false;
    if (scan.file !== file || !Number.isInteger(scan.at) || scan.at > size) {
      scan.file = file;
      scan.at = Math.max(0, size - (continued ? BACK_BYTES : FIRST_LOOK_BYTES));
      skipPartial = scan.at > 0;
    }
    const start = performance.now();
    let want = CHUNK_BYTES;
    while (scan.at < size) {
      if (performance.now() - start > TIME_LIMIT_MS) return { events, caught: false };
      const buffer = Buffer.allocUnsafe(Math.min(want, size - scan.at));
      const got = fs.readSync(fd, buffer, 0, buffer.length, scan.at);
      const end = buffer.lastIndexOf(10, got - 1);
      if (end < 0) {
        if (scan.at + got >= size) break; // the host is still writing this line
        want *= 2; // one line longer than the chunk
        continue;
      }
      const lines = buffer.toString('utf8', 0, end).split('\n');
      if (skipPartial) lines.shift();
      skipPartial = false;
      scan.at += end + 1;
      for (const line of lines) {
        const event = readRecord(line);
        if (event) events.push(event);
      }
    }
    return { events, caught: true };
  } finally {
    fs.closeSync(fd);
  }
}

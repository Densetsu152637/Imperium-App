// The tool calls a transcript (JSON lines) records, newest part of a long file only.
import fs from 'node:fs';

const MAX_BYTES = 16 * 1024 * 1024;

function tail(file) {
  const fd = fs.openSync(file, 'r');
  try {
    const size = fs.fstatSync(fd).size;
    const buf = Buffer.alloc(Math.min(size, MAX_BYTES));
    const n = fs.readSync(fd, buf, 0, buf.length, size - buf.length);
    return buf.subarray(0, n).toString('utf8');
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * [{ name, input, cwd, ok, failed }] of the main chain's tool calls; [] when the file cannot be read.
 * `ok` is true only for a call whose result is in the file and is no error; `failed` only for one whose result is an error.
 */
export function toolCalls(file, { sidechain = false } = {}) {
  let text;
  try {
    text = tail(file);
  } catch {
    return [];
  }
  const out = [];
  const byId = new Map();
  for (const line of text.split('\n')) {
    if (!line.includes('tool_use')) continue;
    let rec;
    try {
      rec = JSON.parse(line);
    } catch {
      continue;
    }
    if ((rec?.isSidechain && !sidechain) || !Array.isArray(rec?.message?.content)) continue;
    for (const part of rec.message.content) {
      if (part?.type === 'tool_use') {
        const call = { name: String(part.name), input: part.input ?? {}, cwd: rec.cwd, ok: false, failed: false };
        out.push(call);
        byId.set(part.id, call);
      } else if (part?.type === 'tool_result' && byId.has(part.tool_use_id)) {
        const done = byId.get(part.tool_use_id);
        done.ok = !part.is_error;
        done.failed = !done.ok;
      }
    }
  }
  return out;
}

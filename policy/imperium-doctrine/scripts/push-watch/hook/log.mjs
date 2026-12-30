// The push log: JSON lines in push.jsonl. A full file is set aside under its own name and only the newest few are kept,
// so the folder stays under about 2.5 MB. Two pushes at the same moment can at worst set aside a short file.
import fs from 'node:fs';
import path from 'node:path';

const CURRENT = 'push.jsonl';
const SET_ASIDE = /^push-\d{13}-\d+\.jsonl$/;
const LARGEST_FILE = 512 * 1024;
const KEPT_FILES = 4;

const setAside = (folder) => fs.readdirSync(folder).filter((name) => SET_ASIDE.test(name)).sort();

export function appendRecord(folder, record, now) {
  fs.mkdirSync(folder, { recursive: true });
  const current = path.join(folder, CURRENT);
  const size = fs.statSync(current, { throwIfNoEntry: false })?.size ?? 0;
  if (size >= LARGEST_FILE) {
    fs.renameSync(current, path.join(folder, `push-${now}-${process.pid}.jsonl`));
    for (const name of setAside(folder).slice(0, -KEPT_FILES)) fs.rmSync(path.join(folder, name), { force: true });
  }
  fs.appendFileSync(current, `${JSON.stringify(record)}\n`);
}

/** All records, oldest first, and how many lines could not be read (a full disk can cut a line short). */
export function readRecords(folder) {
  if (!fs.existsSync(folder)) return { records: [], unreadable: 0 };
  const files = [...setAside(folder), CURRENT].map((name) => path.join(folder, name)).filter((file) => fs.existsSync(file));
  const lines = files.flatMap((file) => fs.readFileSync(file, 'utf8').split('\n')).filter(Boolean);
  const records = lines.map(parseRecord).filter(Boolean);
  return { records, unreadable: lines.length - records.length };
}

function parseRecord(line) {
  try {
    const record = JSON.parse(line);
    return record?.schema === 'doctrine-push/1' && Array.isArray(record.refs) ? record : null;
  } catch {
    return null;
  }
}

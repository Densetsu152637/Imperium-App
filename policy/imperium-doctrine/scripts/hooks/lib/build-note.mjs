// The hooks' way to build-record.mjs, which only a shell command that may build, or that may name a recorded folder,
// loads. The check for the second reads one directory and one list, not every record.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const NAMES_BUILD_FOLDER = /CARGO_(?:BUILD_)?(?:TARGET|BUILD)_DIR|target-dir|build\.build-dir|\b[cg]?make\b|\bctest\b|\bninja\b/i;
export const VARIABLE = /^CARGO_(?:BUILD_)?(?:TARGET|BUILD)_DIR$/i;

/**
 * One place for every plugin installation: the clean-up must see each use, whoever recorded it. The plugin's
 * own data folder (`dataDir`) differs between them.
 */
export const recordsDir = (env = process.env) => path.join(env.DOCTRINE_DATA_DIR || path.join(os.homedir(), '.doctrine'), 'build-folders');

/** True when key `inner` is `outer` or lies inside it. */
export const within = (inner, outer) => inner === outer || inner.startsWith(outer.endsWith('/') ? outer : `${outer}/`);

/** Text with one spelling of paths, to look for a key in it. */
export const plain = (t) => {
  const one = t.replace(/[\\/]+/g, '/').replace(/(^|[\s"'`=:(])\/([a-z])\//gim, '$1$2:/');
  return process.platform === 'linux' ? one : one.toLowerCase();
};

const lastPart = (p) => p.slice(p.lastIndexOf('/') + 1);
const listFile = (dir) => path.join(dir, 'names.list');
const lineOf = (file, rec) => JSON.stringify([path.basename(file), rec.key ?? null, rec.unknown ? null : plain(rec.dir)]);

/** The lines of the list. A half written one is left out; its record is then read itself. */
function listed(dir) {
  if (!fs.existsSync(listFile(dir))) return [];
  return fs.readFileSync(listFile(dir), 'utf8').split('\n').flatMap((line) => {
    try {
      const [name, key, at] = JSON.parse(line);
      return [{ name, key, at, line }];
    } catch { return []; }
  });
}

/** Add a record's folder to the list. A record's file never changes its folder, so a line stays true. */
export function listName(file, rec, known = listed(path.dirname(file))) {
  const line = lineOf(file, rec);
  if (!known.some((k) => k.line === line)) fs.appendFileSync(listFile(path.dirname(file)), `\n${line}\n`);
}

/** Start the list again; the next reading fills it. */
export const forgetNames = (env) => fs.rmSync(listFile(recordsDir(env)), { force: true });

/**
 * The folders of all records: [{ file, key, spellings, names }]. The directory says which records there are and the list
 * only saves reading them, so a list that is missing or behind loses nothing.
 */
export function recordedFolders(env = process.env) {
  const dir = recordsDir(env);
  if (!fs.existsSync(dir)) return [];
  const known = listed(dir);
  const byName = new Map();
  for (const k of known) byName.set(k.name, [...(byName.get(k.name) ?? []), k]);
  return fs.readdirSync(dir).filter((name) => name.endsWith('.json')).flatMap((name) => {
    const file = path.join(dir, name);
    let lines = byName.get(name);
    if (!lines) {
      const rec = JSON.parse(fs.readFileSync(file, 'utf8'));
      const [, key, at] = JSON.parse(lineOf(file, rec));
      lines = [{ key, at }];
      listName(file, rec, known);
    }
    const { key } = lines[0];
    if (!key) return []; // a build into an unknown folder
    const spellings = [...new Set([key, ...lines.map((l) => l.at)])];
    return [{ file, key, spellings, names: spellings.map(lastPart) }];
  });
}

/** Which command a run in a record belongs to; a host that gives a call no name has the agent. */
export const callOf = ({ call, session, agent }) => call ?? `${session ?? ''}/${agent ?? ''}`;
/** The list of the records a command that is running has opened: read after it, so that nothing is worked out twice. */
export const openFile = (who, env) => path.join(recordsDir(env), `${callOf(who).replace(/[^\w-]/g, '_')}.open`);

const OPEN_DAYS_MS = 7 * 86_400_000;
/** Drop the lists of commands that never ended. Their runs stay open in the records, which keeps those folders. */
export function forgetOpen(env) {
  const dir = recordsDir(env);
  for (const name of fs.existsSync(dir) ? fs.readdirSync(dir) : []) {
    const file = path.join(dir, name);
    if (name.endsWith('.open') && Date.now() - (fs.statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? Infinity) > OPEN_DAYS_MS) fs.rmSync(file, { force: true });
  }
}

/** Note the build folder a command names, before and after it runs, for scripts/build-folders.mjs. */
export async function noteBuildFolder(input, env) {
  const command = input.tool_input?.command;
  if (!['Bash', 'PowerShell'].includes(input.tool_name) || typeof command !== 'string') return;
  try {
    if (input.hook_event_name !== 'PreToolUse') {
      const open = openFile({ call: input.tool_use_id, session: input.session_id, agent: input.agent_id }, env);
      if (fs.existsSync(open)) (await import('./build-record.mjs')).endCommand(input, env, open);
      return;
    }
    // A folder in the environment goes to every build, whatever program starts it.
    let load = NAMES_BUILD_FOLDER.test(command) || Object.keys(env ?? {}).some((name) => VARIABLE.test(name));
    const folders = recordedFolders(env);
    if (!load) {
      const [text, cwd] = [plain(command), plain(input.cwd ?? '')];
      // The last part of the path is enough here: the recorder then reads what the command means.
      load = folders.some((f) => f.names.some((n) => text.includes(n)) || f.spellings.some((s) => within(cwd, s)));
    }
    if (load) (await import('./build-record.mjs')).recordCommand(input, env, folders);
  } catch { /* never a reason to refuse the command: without a record the folder is only kept */ }
}

// The pinned context index asks Windows PowerShell whether its folder is private each time it stores output. When the
// answer is no, that costs time on every command and repeats one warning. This gate remembers the answer per session and
// folder. A remembered answer can only skip indexing or skip the early check here: it is never a permission to write,
// because the index still checks the folder itself before each write. A forged or stale memory therefore cannot expose
// output.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { shouldCapture } from '../../context/core.mjs';
import { allowCapture } from '../../context/policy.mjs';
import { privateWindowsDirectory } from '../../context/windows.mjs';
import { tryCatch } from '../../lib/helpers.mjs';
import { dataDir, safeSegment } from './hook-io.mjs';

// Only these two statuses are always a finding about the folder. Any other can also come from a passing failure of the
// check (its script exits with the stage code on any PowerShell error), so it is retried after RETRY_MS.
const LASTING = new Set(['untrusted-ace', 'user-inheritance']);
const RETRY_MS = 10 * 60 * 1000;
// After a check this slow, a second one in the same hook could pass the host's 10-second limit.
const SLOW_CHECK_MS = 3000;
const KEEP_MS = 7 * 24 * 60 * 60 * 1000;
// Windows refuses to replace a file another hook has open; such a rename is tried again.
const BUSY = new Set(['EPERM', 'EACCES', 'EBUSY']);
const RENAME_TRIES = 5;
const TIMEOUT_WARNING = 'Doctrine skipped output indexing because the Windows permissions check timed out.';

const PRIVATE_FOLDER = 'the context index folder (imperium-tools/context-index in the host configuration folder, or under IMPERIUM_CONTEXT_DIR)';
const FIX_ACCESS = `Give only your own user, SYSTEM and Administrators access to ${PRIVATE_FOLDER}, with no inherited entries for anyone else and yours inherited by its files`;
const REASONS = new Map([
  ['directory', ['it is not a plain folder (a link or a file)', `Replace ${PRIVATE_FOLDER} with a normal folder`]],
  ['descriptor', ['its access list could not be read', FIX_ACCESS]],
  ['identity', ['your Windows identity could not be read', 'Restart the session']],
  ['owner-or-empty-dacl', ['its owner is not trusted or its access list is empty', FIX_ACCESS]],
  ['unsupported-ace', ['its access list has a deny or special entry', FIX_ACCESS]],
  ['untrusted-ace', ['another account or group has access to it', FIX_ACCESS]],
  ['user-inheritance', ['your access is not inherited by new files in it', FIX_ACCESS]],
  ['unsupported-path', ['it is not on a local drive', 'Set IMPERIUM_CONTEXT_DIR to a local folder in your user profile']],
  ['timeout', ['the Windows permissions check timed out', 'It is retried after 10 minutes']],
]);
const OTHER = ['the Windows permissions check did not run', 'Check that Windows PowerShell starts; it is retried after 10 minutes'];

function warningFor(status) {
  const [why, action] = REASONS.get(status) ?? OTHER;
  return `Doctrine skipped output indexing: ${why} (check: ${status}). Tool output is kept; only search and lookup indexing is off. ${action}. To turn indexing off, set IMPERIUM_CONTEXT=off.`;
}

function contains(parent, candidate) {
  const relative = path.relative(parent, candidate);
  return relative !== '..' && !relative.startsWith('..' + path.sep) && !path.isAbsolute(relative);
}

/** True when the folder lies in the working repository, or in the working folder outside one. */
function inWorkspace(cwd, folder) {
  const physical = fs.existsSync(cwd) ? fs.realpathSync.native(cwd) : cwd;
  for (let current = physical; current !== path.dirname(current); current = path.dirname(current)) {
    if (fs.existsSync(path.join(current, '.git'))) return contains(current, folder);
  }
  return contains(physical, folder);
}

/** The folder the index writes to, by the rules of the context policy; null where it would refuse without a check. */
function indexFolder(input, env, host) {
  if (typeof input.cwd !== 'string' || !path.isAbsolute(input.cwd)) return null;
  const hostRoot = host === 'claude'
    ? env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude')
    : env.CODEX_HOME || path.join(os.homedir(), '.codex');
  const base = env.IMPERIUM_CONTEXT_DIR || env.DOCTRINE_DATA_DIR || path.join(hostRoot, 'imperium-tools');
  if (!path.isAbsolute(base)) return null;
  if (!contains(fs.realpathSync.native(os.userInfo().homedir), path.resolve(base))) return null;
  const folder = path.join(path.resolve(base), 'context-index', host);
  return inWorkspace(path.resolve(input.cwd), folder) ? null : folder;
}

/** Identity and change time of the folder. Changing its access list changes the change time. */
function stampOf(folder) {
  const meta = fs.statSync(folder, { bigint: true, throwIfNoEntry: false });
  return meta ? `${meta.dev}:${meta.ino}:${meta.birthtimeNs}:${meta.ctimeNs}` : null;
}

function memoryFile(input, env, host) {
  return path.join(dataDir({ ...env, DOCTRINE_HOST: env.DOCTRINE_HOST || host }), 'index-gate', `${safeSegment(input.session_id)}.json`);
}

function recall(file) {
  const read = tryCatch(() => JSON.parse(fs.readFileSync(file, 'utf8')));
  return read.ok && read.value && typeof read.value === 'object' ? read.value : {};
}

function replace(temporary, file) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return fs.renameSync(temporary, file);
    } catch (error) {
      if (attempt === RENAME_TRIES || !BUSY.has(error.code)) throw error;
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10 * attempt);
  }
}

/**
 * Take the message for this session and folder; false when it was taken already. Creating the marker is atomic, so
 * parallel hooks cannot both take it. A lasting reason has its own marker, so it still follows a passing one.
 */
function claim({ file, folder }, reason) {
  const stem = `${file}.${createHash('sha256').update(folder).digest('hex').slice(0, 12)}`;
  const lasting = LASTING.has(reason);
  if (!lasting && fs.existsSync(`${stem}.lasting`)) return false;
  try {
    fs.writeFileSync(`${stem}.${lasting ? 'lasting' : 'passing'}`, '', { flag: 'wx' });
    return true;
  } catch (error) {
    // Without a writable memory the message is shown rather than lost.
    return error.code !== 'EEXIST';
  }
}

/** Best effort. False when the entry could not be saved. */
function remember(file, folder, entry) {
  return tryCatch(() => {
    const root = path.dirname(file);
    fs.mkdirSync(root, { recursive: true });
    const temporary = `${file}.${process.pid}.tmp`;
    fs.writeFileSync(temporary, JSON.stringify({ ...recall(file), [folder]: entry }), 'utf8');
    replace(temporary, file);
    for (const name of fs.readdirSync(root)) {
      const old = path.join(root, name);
      tryCatch(() => Date.now() - fs.statSync(old).mtimeMs > KEEP_MS && fs.rmSync(old, { force: true }));
    }
  }).ok;
}

function check(folder) {
  let status = 'check-failed';
  privateWindowsDirectory(folder, (code) => { status = code; });
  return status;
}

/**
 * Remember a status for the folder as it was before the check. True when its reason should be shown now: the first
 * reason of the session, or the first lasting one after a passing one. `reason` is null when there is nothing to show.
 */
function record(state, status, stamp, reason = status === 'private' ? null : status) {
  remember(state.file, state.folder, { stamp, status, at: Date.now() });
  return reason !== null && claim(state, reason);
}

function stillRefused(entry, stamp) {
  if (!entry || entry.status === 'private' || entry.stamp !== stamp) return false;
  return LASTING.has(entry.status) || Date.now() - entry.at < RETRY_MS;
}

const OPEN = { open: true, succeeded() {}, failed: (warning) => warning };

/**
 * Whether output may be offered to the index for this hook input. When `open` is false, skip the index and show
 * `warning` if it is set. When it is true, call `succeeded()` after a capture, and `failed(warning)` with the index's
 * own permissions warning, which returns the warning to show (or undefined).
 */
export function indexGate(input, text, env = process.env, host = 'codex') {
  const gate = tryCatch(() => {
    if (process.platform !== 'win32' || !input?.session_id) return OPEN;
    // Only check where the index itself would.
    if (!shouldCapture(text, env) || !allowCapture(input, text, env)) return OPEN;
    const folder = indexFolder(input, env, host);
    if (!folder) return OPEN;
    const state = { file: memoryFile(input, env, host), folder };
    const stamp = stampOf(folder);
    const entry = recall(state.file)[folder];
    if (stillRefused(entry, stamp)) return { open: false };
    // A folder the index has yet to create cannot be checked; the index checks it as it creates it.
    if (stamp && entry?.status !== 'private') {
      // Without a memory an early check is only a second run of the index's own one.
      if (!remember(state.file, folder, entry ?? {})) {
        return { ...OPEN, failed: (warning) => (claim(state, 'unverified') ? warning : undefined) };
      }
      const started = performance.now();
      const status = check(folder);
      const warning = record(state, status, stamp) ? warningFor(status) : undefined;
      if (status !== 'private' || performance.now() - started > SLOW_CHECK_MS) return { open: false, warning };
    }
    // The index's own check runs between here and `failed`.
    const opened = performance.now();
    return {
      open: true,
      succeeded: () => {
        const now = stampOf(folder);
        if (recall(state.file)[folder]?.status !== 'private' && now) record(state, 'private', now);
      },
      failed: (warning) => {
        const before = stampOf(folder);
        // A second check after a timeout or a slow one could pass the host's time limit. The reason then stays unknown,
        // so the index's own warning is shown and the folder is checked again later.
        if (warning !== TIMEOUT_WARNING && performance.now() - opened > SLOW_CHECK_MS) {
          return record(state, 'unverified', before) ? warning : undefined;
        }
        const status = warning === TIMEOUT_WARNING ? 'timeout' : check(folder);
        // A recheck that passes leaves the reason unknown, so the index's own warning stands for it.
        if (status === 'private') return record(state, status, before, 'unverified') ? warning : undefined;
        return record(state, status, before) ? warningFor(status) : undefined;
      },
    };
  });
  return gate.ok ? gate.value : OPEN;
}

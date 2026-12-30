import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { tryCatch } from '../lib/helpers.mjs';
import { realPath } from '../lib/real-path.mjs';
import { openStore, pruneStore } from './store.mjs';
import { privateWindowsDirectory } from './windows.mjs';

const HOSTS = new Set(['codex', 'claude']);
const KEY = /^[a-f0-9]{64}$/;
const KEY_LENGTH = 64;
const SIDECARS = ['-journal', '-wal', '-shm'];
const RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
// Work per capture is bounded by count, not elapsed time: at most PRUNE_DB_LIMIT due records are claimed,
// and each claimed scope is pruned by pruneStore, which waits zero time on a busy lock and skips the scope.
// A slow claim therefore never cuts the claimed scopes' pruning short.
const PRUNE_DB_LIMIT = 2;
const PRUNE_RETRY_MS = 24 * 60 * 60 * 1000;
const REGISTRY_FILE = 'sweep.sqlite';
const REGISTRY_APPLICATION_ID = 0x44435357; // DCSW
const REGISTRY_TIMEOUT_MS = 20;
const SQLITE_READONLY_ROLLBACK = 776;
const SQLITE_HEADER_BYTES = 100;
const SQLITE_APPLICATION_ID_OFFSET = 68;
const SQLITE_MAGIC = Buffer.from('SQLite format 3\0');
const CONTROL = /[\u0000-\u0008\u000b\u000e-\u001a\u001c-\u001f\u007f-\u009f]/u;
const CREDENTIAL_VALUE = /(?:-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----|\b(?:gh[pousr]_|github_pat_|xox[baprs]-|sk-(?:proj-)?)[a-z0-9_-]{16,}|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b|\beyJ[a-z0-9_-]+\.[a-z0-9_-]+\.[a-z0-9_-]+\b|https?:\/\/[^/\s@]+:[^/\s@]+@)/i;
const CREDENTIAL_FIELD = /\b(?:authorization["']?\s*[:=]\s*["']?(?:bearer|basic)\s+\S+|(?:[a-z0-9_]*(?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|secret(?:[_-]?(?:access[_-]?)?key)?|private[_-]?key|password|passwd)|token)["']?\s*[:=]\s*["']?[^"'\s,;}]{4,})/i;
const CREDENTIAL_SOURCE = /(?:^|[\s"'\\/])(?:\.env(?:\.[a-z0-9_-]+)?|\.netrc|\.npmrc|\.pypirc|\.git-credentials|id_(?:rsa|ecdsa|ed25519)|credentials)(?=$|[\s"'\\/;])|(?:^|[;&|]\s*)(?:printenv\b|env(?:\s|$)|set(?:\s|$)|Get-ChildItem\s+env:|Get-Item\s+env:)|\bgit\s+credential\b/i;

function disabled(env) {
  // Every off switch counts: an older setting that turned capture off must keep doing so.
  return [env.IMPERIUM_CONTEXT, env.DOCTRINE_CONTEXT].some((value) => ['0', 'off'].includes(String(value ?? '').trim().toLowerCase()))
    || [env.IMPERIUM_CONTEXT_TRIMCHARS, env.CLAUDE_PLUGIN_OPTION_TRIMCHARS].some((value) => String(value ?? '').trim() === '0');
}

function identity(value) {
  return typeof value === 'string' && value.length <= 1024 && value.trim() !== '' && !/[\u0000-\u001f]/u.test(value);
}

function absolutePath(value) {
  if (typeof value !== 'string' || !path.isAbsolute(value) || /[\u0000-\u001f]/u.test(value)) return null;
  if (process.platform === 'win32' && (!/^[a-z]:[\\/]/i.test(value) || value.slice(2).includes(':'))) return null;
  return path.resolve(value);
}

function indexRoot(env, host) {
  const hostRoot = host === 'claude'
    ? env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude')
    : env.CODEX_HOME || path.join(os.homedir(), '.codex');
  const base = env.IMPERIUM_CONTEXT_DIR || env.DOCTRINE_DATA_DIR || path.join(hostRoot, 'imperium-tools');
  const absolute = absolutePath(base);
  if (!absolute) return null;
  if (process.platform === 'win32') {
    // Node cannot enforce a Windows DACL. Inherit protection only inside the OS user's profile.
    const profile = fs.realpathSync.native(os.userInfo().homedir);
    if (!contains(profile, absolute)) return null;
  }
  return path.join(absolute, 'context-index', host);
}

function stats(file) {
  return fs.lstatSync(file, { throwIfNoEntry: false });
}

function owned(meta) {
  return typeof process.getuid !== 'function' || meta.uid === process.getuid();
}

function safeFile(meta) {
  return !meta || (meta.isFile() && meta.nlink === 1 && owned(meta));
}

function safeDirectory(dir, create, reportPermissionFailure) {
  const { root } = path.parse(dir);
  let current = root;
  // Create one segment at a time to reject symlinks before touching their targets.
  for (const segment of dir.slice(root.length).split(path.sep)) {
    current = path.join(current, segment);
    if (create && !stats(current)) {
      const made = tryCatch(() => fs.mkdirSync(current, { mode: 0o700 }));
      if (!made.ok && !stats(current)) return false;
    }
    const meta = stats(current);
    if (!meta?.isDirectory() || path.relative(current, fs.realpathSync.native(current)) !== '') return false;
    // A sticky ancestor such as /tmp allows private children without allowing third-party replacement.
    if (process.platform !== 'win32' && (meta.mode & 0o022) !== 0 && (meta.mode & 0o1000) === 0) return false;
    if (current === dir && (!owned(meta) || (process.platform !== 'win32' && (meta.mode & 0o077) !== 0))) {
      return false;
    }
  }
  if (process.platform !== 'win32') return true;
  return privateWindowsDirectory(dir, (status) => {
    if (status === 'private') return;
    const reason = status === 'timeout'
      ? 'the Windows permissions check timed out.'
      : 'Windows could not verify private index permissions.';
    reportPermissionFailure?.(`Doctrine skipped output indexing because ${reason}`);
  });
}

function contains(parent, candidate) {
  const relative = path.relative(parent, candidate);
  return relative === '' || (relative !== '..' && !relative.startsWith('..' + path.sep) && !path.isAbsolute(relative));
}

function insideWorkspace(cwd, dir) {
  const physicalCwd = fs.existsSync(cwd) ? fs.realpathSync.native(cwd) : cwd;
  for (let current = physicalCwd; current !== path.dirname(current); current = path.dirname(current)) {
    if (stats(path.join(current, '.git'))) return contains(current, dir);
  }
  return contains(physicalCwd, dir);
}

function safeSidecars(file) {
  return SIDECARS.every((suffix) => safeFile(stats(file + suffix)));
}

function initializeRegistry(db) {
  const { application_id: application } = db.prepare('PRAGMA application_id').get();
  if (application === REGISTRY_APPLICATION_ID) return;
  if (application !== 0 || db.prepare('SELECT 1 FROM sqlite_schema LIMIT 1').get()) {
    throw new Error('Unrecognized context sweep registry');
  }
  db.exec(
    'CREATE TABLE sweep (key TEXT PRIMARY KEY NOT NULL, due INTEGER NOT NULL) STRICT;'
    + 'CREATE INDEX sweep_due ON sweep(due, key);'
    + 'PRAGMA application_id = ' + REGISTRY_APPLICATION_ID,
  );
}

function readRegistry(DatabaseSync, location, readOnly) {
  const db = new DatabaseSync(location, { readOnly });
  try {
    db.exec('PRAGMA busy_timeout = ' + REGISTRY_TIMEOUT_MS);
    const { application_id: application } = db.prepare('PRAGMA application_id').get();
    if (application !== REGISTRY_APPLICATION_ID) return false;
    db.prepare('SELECT key, due FROM sweep LIMIT 1').get();
    return true;
  } finally {
    db.close();
  }
}

function registryHeaderMatches(file) {
  const entry = stats(file);
  if (!entry || !safeFile(entry)) return false;
  const fd = fs.openSync(file, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0));
  try {
    const opened = fs.fstatSync(fd);
    if (!safeFile(opened) || opened.dev !== entry.dev || opened.ino !== entry.ino) return false;
    const header = Buffer.alloc(SQLITE_HEADER_BYTES);
    return fs.readSync(fd, header, 0, header.length, 0) === header.length
      && header.subarray(0, SQLITE_MAGIC.length).equals(SQLITE_MAGIC)
      && header.readUInt32BE(SQLITE_APPLICATION_ID_OFFSET) === REGISTRY_APPLICATION_ID;
  } finally {
    fs.closeSync(fd);
  }
}

function checkRegistry(DatabaseSync, file, writerLocation) {
  try {
    return readRegistry(DatabaseSync, file, true);
  } catch (error) {
    if (error?.code !== 'ERR_SQLITE_ERROR' || error.errcode !== SQLITE_READONLY_ROLLBACK) throw error;
    // A writable first read can roll back a hot journal. Restrict this to identified, existing registries.
    if (!registryHeaderMatches(file) || !safeSidecars(file)) return false;
    return readRegistry(DatabaseSync, writerLocation, false) && readRegistry(DatabaseSync, file, true);
  }
}

function claimSweep(file, active, now, meta) {
  const { DatabaseSync } = process.getBuiltinModule('node:sqlite') ?? {};
  if (!DatabaseSync) return null;
  const writerLocation = pathToFileURL(file);
  writerLocation.searchParams.set('mode', meta ? 'rw' : 'rwc');
  // Opening a new registry can leave an empty file before its initialization transaction begins.
  if (meta && meta.size !== 0 && !checkRegistry(DatabaseSync, file, writerLocation)) return null;
  const db = new DatabaseSync(writerLocation);
  try {
    db.exec('PRAGMA busy_timeout = ' + REGISTRY_TIMEOUT_MS);
    db.exec('BEGIN IMMEDIATE');
    initializeRegistry(db);
    db.prepare('INSERT OR IGNORE INTO sweep (key, due) VALUES (?, ?)').run(active, now + RETENTION_MS);
    // Claim in due/key order and move attempts to the back even if a scope is busy, empty, or invalid.
    const claimed = db.prepare('SELECT key FROM sweep WHERE due <= ? AND key <> ? ORDER BY due, key LIMIT ?')
      .all(now, active, PRUNE_DB_LIMIT);
    const reschedule = db.prepare('UPDATE sweep SET due = ? WHERE key = ?');
    for (const { key } of claimed) reschedule.run(now + PRUNE_RETRY_MS, key);
    db.exec('COMMIT');
    return claimed;
  } finally {
    db.close();
  }
}

function databaseFile(dir, key) {
  return path.join(dir, 'scope-' + key + '.sqlite');
}

function pruneExpired(dir, claims, now) {
  for (const { key } of claims) {
    if (typeof key !== 'string' || key.length !== KEY_LENGTH || !KEY.test(key)) continue;
    tryCatch(() => {
      const file = databaseFile(dir, key);
      const meta = stats(file);
      // File age is only a hint to avoid opening active databases. SQLite rechecks individual row ages.
      if (meta && safeFile(meta) && now - meta.mtimeMs > RETENTION_MS && safeSidecars(file)) {
        pruneStore({ file, key }, now);
      }
    });
  }
}

function locateScope(dir, key, create, reportPermissionFailure) {
  if (!safeDirectory(dir, create, reportPermissionFailure)) return null;
  const file = databaseFile(dir, key);
  const meta = stats(file);
  if ((!create && !meta) || !safeFile(meta) || !safeSidecars(file)) return null;
  if (create) {
    const now = Date.now();
    const registry = path.join(dir, REGISTRY_FILE);
    const registryMeta = stats(registry);
    if (!safeFile(registryMeta) || !safeSidecars(registry)) return null;
    const claims = tryCatch(() => claimSweep(registry, key, now, registryMeta));
    if (claims.ok && claims.value) {
      pruneExpired(dir, claims.value, now);
    } else {
      // New scopes must register before writing. An initialized scope has already passed that gate
      // and can keep writing while maintenance is unavailable. Retry registration on every capture.
      if (!meta || !tryCatch(() => openStore({ file, key }, { readOnly: true }).close()).ok) return null;
    }
  }
  return { file, key };
}

/**
 * Resolve an isolated scope. Capture may create the private directory and prune stale rows.
 * Unsafe storage returns null. The optional reporter receives a fixed Windows permissions warning.
 */
export function resolveScope(input, env = process.env, host = 'codex', { create = true, reportPermissionFailure } = {}) {
  if (disabled(env) || !HOSTS.has(host) || !identity(input?.session_id)) return null;
  const agent = input.agent_id ?? '';
  if (agent !== '' && !identity(agent)) return null;
  const cwd = absolutePath(input.cwd);
  if (!cwd) return null;
  const located = tryCatch(() => {
    const dir = indexRoot(env, host);
    if (!dir || insideWorkspace(cwd, dir) || insideWorkspace(cwd, realPath(dir))) return null;
    const key = createHash('sha256').update(JSON.stringify([host, input.session_id, agent, cwd])).digest('hex');
    return locateScope(dir, key, create, reportPermissionFailure);
  });
  return located.ok ? located.value : null;
}

/** Open an existing scope selected by its opaque key. Invalid, disabled, missing or unsafe scopes return null. */
export function openScope(key, env = process.env, host = 'codex') {
  if (disabled(env) || !HOSTS.has(host) || typeof key !== 'string' || key.length !== KEY_LENGTH || !KEY.test(key)) return null;
  const located = tryCatch(() => {
    const dir = indexRoot(env, host);
    return dir ? locateScope(dir, key, false) : null;
  });
  return located.ok ? located.value : null;
}

/** Deny capture of disabled, unidentified, credential-like or binary payloads without persisting any metadata. */
export function allowCapture(input, text, env = process.env) {
  if (disabled(env) || !identity(input?.session_id) || !identity(input?.tool_use_id)) return false;
  if (typeof text !== 'string' || text.length === 0 || CONTROL.test(text) || text.includes('\ufffd')) return false;
  if (CREDENTIAL_VALUE.test(text) || CREDENTIAL_FIELD.test(text)) return false;
  return ['command', 'file_path', 'path'].every((field) => {
    const source = input.tool_input?.[field];
    return typeof source !== 'string' || !CREDENTIAL_SOURCE.test(source);
  });
}

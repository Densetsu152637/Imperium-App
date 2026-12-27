// Host installer core (DCT-XHOST/XH13): copy a built package into a local target directory.
// Fail closed: the package must match its generated.lock, every path must stay inside the target, no symlink may sit on a
// path, every existing ancestor of a destination is a directory, and an existing differing file is refused unless overwrite is
// asked for, and then it is backed up first. A target directory that does not exist yet is created, after the same checks on its
// nearest existing ancestor. All checks run before the first write, so a refusal leaves the target untouched.
import { createHash } from 'node:crypto';
import { closeSync, copyFileSync, constants, existsSync, lstatSync, mkdirSync, opendirSync, openSync, readFileSync, readSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, isAbsolute, join, posix, relative, resolve, sep } from 'node:path';
import { LOCK_NAME, sha256, verifyLock } from './pack.mjs';

export const MANIFEST_NAME = '.doctrine-install.json';
export const BACKUP_DIR = '.doctrine-backup';

export class InstallRefusal extends Error {}
const refuse = (msg) => { throw new InstallRefusal(msg); };

/** Split a package-relative path into safe segments, or refuse. Only plain posix relative paths pass. */
export function safeSegments(rel) {
  if (typeof rel !== 'string' || rel === '') refuse(`unsafe path: ${JSON.stringify(rel)}`);
  if (rel.includes('\0') || rel.includes('\\') || rel.startsWith('/') || /^[a-zA-Z]:/.test(rel) || isAbsolute(rel)) refuse(`unsafe path (absolute or not plain posix): ${rel}`);
  const segs = rel.split('/');
  if (segs.some((s) => s.includes(':'))) refuse(`unsafe path (colon in a segment; NTFS stream): ${rel}`);
  if (segs.some((s) => s === '' || s === '.' || s === '..')) refuse(`unsafe path (traversal or empty segment): ${rel}`);
  if (segs[0].toLowerCase() === BACKUP_DIR || rel.toLowerCase() === MANIFEST_NAME || rel.toLowerCase() === LOCK_NAME) refuse(`reserved path: ${rel}`);
  return segs;
}

/** Resolve `segs` under `base` and refuse when the result leaves it, any existing component is a symlink, or an existing ancestor is not a directory. */
function inside(base, segs, what) {
  const dest = join(base, ...segs);
  const rel = relative(base, dest);
  if (rel === '' || rel.startsWith('..') || isAbsolute(rel)) refuse(`${what} escapes the target: ${segs.join('/')}`);
  let cur = base;
  for (const [i, s] of segs.entries()) {
    cur = join(cur, s);
    let st;
    try { st = lstatSync(cur); } catch { break; }
    if (st.isSymbolicLink()) refuse(`${what} passes through a symlink: ${cur}`);
    if (i < segs.length - 1 && !st.isDirectory()) refuse(`${what} has an ancestor that is not a directory: ${cur}`);
  }
  return dest;
}

/**
 * Plan and perform an install.
 * @param {string} pack built package directory
 * @param {string} target directory to install into; created, with its missing parents, when absent
 * @param {{ overwrite?: boolean, dryRun?: boolean, host?: string, now?: () => Date }} opts
 * @returns {{ host: string, written: string[], unchanged: string[], backedUp: string[], backupDir: string|null, dryRun: boolean, inventory?: object }}
 */
export function install(pack, target, { overwrite = false, dryRun = false, host, now = () => new Date() } = {}) {
  if (!existsSync(pack) || !statSync(pack).isDirectory()) refuse(`package directory not found: ${pack}`);
  const problems = verifyLock(pack);
  if (problems.length) refuse(`package does not match its ${LOCK_NAME}: ${problems.join('; ')}`);
  const lock = JSON.parse(readFileSync(join(pack, LOCK_NAME), 'utf8'));
  if (lock.schema !== 'doctrine-pack/1' || typeof lock.host !== 'string' || !lock.files || typeof lock.files !== 'object') refuse(`${LOCK_NAME} is not a doctrine-pack/1 lock`);
  if (lock.host === 'claude-code') refuse('the Claude Code package installs as a plugin, not through the host installer');
  if (host && host !== lock.host) refuse(`package is for ${lock.host}, not ${host}`);
  const { base, missing } = resolveTarget(target);

  const packRoot = realpathSync(pack);
  const entries = [];
  for (const [rel, hash] of Object.entries(lock.files).sort(([a], [b]) => (a < b ? -1 : 1))) {
    const segs = safeSegments(rel);
    const src = inside(packRoot, segs, 'package file');
    const body = readFileSync(src);
    if (sha256(body) !== hash) refuse(`${rel}: changed since the lock was verified`);
    entries.push({ rel, segs, body, dest: inside(base, segs, 'destination') });
  }
  const stamp = now().toISOString().replace(/[:.]/g, '-');
  const manifest = { schema: 'doctrine-install/1', host: lock.host, status: lock.status, installedAt: now().toISOString(), files: lock.files };
  entries.push({ rel: MANIFEST_NAME, segs: [MANIFEST_NAME], body: Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`, 'utf8'), dest: inside(base, [MANIFEST_NAME], 'destination'), manifest: true });

  const writes = [];
  const unchanged = [];
  const conflicts = [];
  for (const e of entries) {
    const st = lstatOrNull(e.dest);
    if (!st) { writes.push({ ...e, existing: false }); continue; }
    if (st.isSymbolicLink() || !st.isFile()) refuse(`${e.rel}: the destination exists and is not a regular file`);
    if (!e.manifest && sha256(readFileSync(e.dest)) === sha256(e.body)) { unchanged.push(e.rel); continue; }
    if (e.manifest) { writes.push({ ...e, existing: false }); continue; }
    if (!overwrite) conflicts.push(e.rel);
    writes.push({ ...e, existing: true });
  }
  if (writes.some((w) => w.existing)) {
    const st = lstatOrNull(inside(base, [BACKUP_DIR], 'backup directory'));
    if (st && (st.isSymbolicLink() || !st.isDirectory())) refuse(`${BACKUP_DIR} exists and is not a directory`);
  }
  if (conflicts.length) refuse(`refusing to overwrite ${conflicts.length} existing file(s) without --overwrite (they would be backed up first): ${conflicts.join(', ')}`);

  const result = { host: lock.host, written: writes.filter((w) => !w.manifest).map((w) => w.rel), unchanged, backedUp: writes.filter((w) => w.existing).map((w) => w.rel), backupDir: null, dryRun };
  if (dryRun) return { ...result, inventory: previewInventory(base, lock) };

  if (missing) mkdirSync(base, { recursive: true });
  let backupRoot = null;
  if (result.backedUp.length) {
    const parent = inside(base, [BACKUP_DIR], 'backup directory');
    mkdirSync(parent, { recursive: true });
    for (let i = 0; ; i += 1) {
      const cand = join(parent, i ? `${stamp}-${i}` : stamp);
      try { mkdirSync(cand); backupRoot = cand; break; } catch (err) { if (err.code !== 'EEXIST') throw err; }
    }
    result.backupDir = relative(base, backupRoot).split(sep).join('/');
    for (const w of writes.filter((x) => x.existing)) {
      const copy = join(backupRoot, ...w.segs);
      mkdirSync(dirname(copy), { recursive: true });
      copyFileSync(w.dest, copy, constants.COPYFILE_EXCL);
      if (sha256(readFileSync(copy)) !== sha256(readFileSync(w.dest))) refuse(`${w.rel}: backup does not match the original; nothing was overwritten`);
    }
  }
  // Not atomic: a write that fails midway leaves earlier files replaced. Originals are backed up first, so restore from the backup directory.
  for (const w of writes) {
    mkdirSync(dirname(w.dest), { recursive: true });
    inside(base, w.segs, 'destination');
    const tmp = `${w.dest}.doctrine-tmp-${process.pid}`;
    try {
      writeFileSync(tmp, w.body, { flag: 'wx' });
      renameSync(tmp, w.dest);
    } catch (err) {
      rmSync(tmp, { force: true });
      throw err;
    }
  }
  return result;
}

const PREVIEW_ENTRY_LIMIT = 10_000;
const PREVIEW_HASH_CHUNK_BYTES = 64 * 1024;

const reservedNames = new Set([MANIFEST_NAME, LOCK_NAME, BACKUP_DIR].map((name) => name.toLowerCase()));

function previewInventory(base, lock) {
  const file = inside(base, [MANIFEST_NAME], 'installed manifest');
  const stat = lstatSync(file, { throwIfNoEntry: false });
  if (!stat) return { status: 'unknown' };
  if (!stat.isFile()) refuse(`${MANIFEST_NAME}: not a regular file`);

  let manifest;
  try {
    manifest = JSON.parse(readFileSync(file, 'utf8'));
  } catch {
    refuse(`${MANIFEST_NAME}: could not read a valid JSON manifest`);
  }
  if (manifest?.schema !== 'doctrine-install/1' || manifest.host !== lock.host ||
      !manifest.files || typeof manifest.files !== 'object' || Array.isArray(manifest.files)) {
    refuse(`${MANIFEST_NAME}: invalid install manifest for ${lock.host}`);
  }

  const inventory = { status: 'known', missing: [], modified: [], unchanged: [] };
  const ownedByParent = new Map();
  for (const [rel, hash] of Object.entries(manifest.files)) {
    const { state, directoryKey, fileKey } = managedState(base, rel, hash);
    inventory[state].push(rel);
    if (!fileKey) continue;
    if (!ownedByParent.has(directoryKey)) ownedByParent.set(directoryKey, new Set());
    ownedByParent.get(directoryKey).add(fileKey);
  }
  const paths = [...Object.keys(manifest.files), ...Object.keys(lock.files)];
  return { ...inventory, ...listUnowned(base, paths, ownedByParent) };
}

function managedState(base, rel, hash) {
  const segments = safeSegments(rel);
  if (process.platform === 'win32' && segments.some((seg) => /[<>"|?*]|[. ]$|^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)/iu.test(seg))) {
    refuse(`unsafe path in ${MANIFEST_NAME}: ${rel}`);
  }
  if (typeof hash !== 'string' || !/^[a-f0-9]{64}$/.test(hash)) refuse(`${rel}: invalid hash in ${MANIFEST_NAME}`);
  const dest = inside(base, segments, 'installed file');
  const stat = lstatSync(dest, { bigint: true, throwIfNoEntry: false });
  if (!stat) return { state: 'missing' };
  if (!stat.isFile()) refuse(`${rel}: installed path is not a regular file`);
  return {
    state: hashManagedFile(dest) === hash ? 'unchanged' : 'modified',
    directoryKey: previewIdentity(lstatSync(dirname(dest), { bigint: true }), posix.dirname(rel)),
    fileKey: previewIdentity(stat, rel),
  };
}

function previewIdentity(stat, rel) {
  if (!stat.ino) refuse(`${rel}: filesystem identity is unavailable for the install inventory`);
  return `${stat.dev}:${stat.ino}`;
}

function hashManagedFile(path) {
  const hash = createHash('sha256');
  const chunk = Buffer.allocUnsafe(PREVIEW_HASH_CHUNK_BYTES);
  const fd = openSync(path, 'r');
  try {
    for (let size = readSync(fd, chunk, 0, chunk.length, null); size; size = readSync(fd, chunk, 0, chunk.length, null)) {
      hash.update(chunk.subarray(0, size));
    }
  } finally {
    closeSync(fd);
  }
  return hash.digest('hex');
}

function listUnowned(base, paths, ownedByParent) {
  const dirs = new Set(['.', ...paths.map((rel) => posix.dirname(rel))]);
  const scanned = new Set();
  const unowned = [];
  let seen = 0;
  for (const parent of dirs) {
    const path = parent === '.' ? base : inside(base, safeSegments(parent), 'inventory directory');
    const stat = lstatSync(path, { bigint: true, throwIfNoEntry: false });
    if (!stat) continue;
    if (!stat.isDirectory()) refuse(`${parent}: inventory path is not a directory`);
    const key = previewIdentity(stat, parent);
    if (scanned.has(key)) continue;
    scanned.add(key);
    const owned = ownedByParent.get(key);
    const dir = opendirSync(path);
    try {
      for (let entry = dir.readSync(); entry; entry = dir.readSync()) {
        if (++seen > PREVIEW_ENTRY_LIMIT) return { unowned: unowned.sort(), truncated: true };
        const rel = parent === '.' ? entry.name : `${parent}/${entry.name}`;
        if (entry.isFile() && !reservedNames.has(rel.toLowerCase()) && isUnowned(path, entry.name, owned)) unowned.push(rel);
      }
    } finally {
      dir.closeSync();
    }
  }
  return { unowned: unowned.sort(), truncated: false };
}

function isUnowned(parent, name, owned) {
  if (!owned) return true;
  const stat = lstatSync(join(parent, name), { bigint: true, throwIfNoEntry: false });
  return stat?.isFile() && !owned.has(previewIdentity(stat, name));
}

/**
 * The directory to install into. An existing target must be a directory (symlinks resolve, as the user named it). A missing one
 * is accepted when its nearest existing ancestor is a directory; the missing part is then created under that ancestor's real path.
 */
function resolveTarget(target) {
  const abs = resolve(target);
  if (lstatOrNull(abs)) {
    if (!existsSync(abs) || !statSync(abs).isDirectory()) refuse(`target is not a directory: ${target}`);
    return { base: realpathSync(abs), missing: false };
  }
  let anc = abs;
  while (!lstatOrNull(anc)) {
    const up = dirname(anc);
    if (up === anc) refuse(`target directory has no existing ancestor: ${target}`);
    anc = up;
  }
  if (!existsSync(anc) || !statSync(anc).isDirectory()) refuse(`target ancestor is not a directory: ${anc}`);
  const tail = relative(anc, abs).split(sep);
  if (tail.some((s) => s === '' || s === '.' || s === '..')) refuse(`unsafe target path: ${target}`);
  return { base: join(realpathSync(anc), ...tail), missing: true };
}

function lstatOrNull(p) {
  try { return lstatSync(p); } catch { return null; }
}

/**
 * Check an installed target against its `.doctrine-install.json` manifest; returns the problems, empty when every installed file is
 * present and matches. Files the manifest does not list (the user's own, the backups) are not the installer's and are ignored.
 */
export function verifyInstall(dir) {
  const file = join(dir, MANIFEST_NAME);
  if (!existsSync(file)) return [`${MANIFEST_NAME}: missing`];
  let manifest;
  try { manifest = JSON.parse(readFileSync(file, 'utf8')); } catch (err) { return [`${MANIFEST_NAME}: not valid JSON (${err.message})`]; }
  if (manifest?.schema !== 'doctrine-install/1' || !manifest.files || typeof manifest.files !== 'object') return [`${MANIFEST_NAME}: not a doctrine-install/1 manifest`];
  const base = realpathSync(dir);
  const problems = [];
  for (const [rel, hash] of Object.entries(manifest.files)) {
    try {
      const path = inside(base, safeSegments(rel), 'installed file');
      const st = lstatOrNull(path);
      if (!st) problems.push(`${rel}: listed in the manifest but missing`);
      else if (!st.isFile()) problems.push(`${rel}: not a regular file`);
      else if (sha256(readFileSync(path)) !== hash) problems.push(`${rel}: hash differs from the manifest`);
    } catch (err) {
      if (!(err instanceof InstallRefusal)) throw err;
      problems.push(`${rel}: ${err.message}`);
    }
  }
  return problems;
}

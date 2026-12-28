// Where the claims of a plan live: one SQLite file per plan in ~/.imperium-tools/plan-state (or IMPERIUM_PLAN_STATE_DIR),
// the same for every host and every copy of this tool. Name, tables and version are frozen in FORMATS.md.
// A store that cannot be used is an error with exit code 4. There is never a fallback, because two stores for one plan
// would let two agents hold one node.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { git, realPath, worktreeOf } from './git.mjs';
import { attempt, err, ok } from './result.mjs';
import { clean } from './text.mjs';

export const STORE_EXIT = 4;
const APPLICATION_ID = 0x494d504e;
const USER_VERSION = 1;
const BUSY_MS = 5000;

export const stateDir = (env) => env.IMPERIUM_PLAN_STATE_DIR || path.join(os.homedir(), '.imperium-tools', 'plan-state');
export const storeFile = (env, key) => path.join(stateDir(env), `${key}.sqlite`);

/** A remote address without scheme, user and .git. The host, and on github.com the whole path, is in lower case. */
export function normalUrl(url) {
  const text = url.trim();
  const tidy = (p) => p.replace(/\\/g, '/').replace(/\/+$/, '').replace(/\.git$/i, '');
  const isFile = /^file:\/\//i.test(text);
  const web = isFile ? null : /^[a-z][a-z0-9+.-]*:\/\/(?:[^/@]*@)?([^/]+)\/(.*)$/i.exec(text) ?? /^(?:[^@/\\:]+@)?([^:/\\]{2,}):(?!\/\/)(.+)$/.exec(text);
  if (!web) return tidy(text.replace(/^file:\/\//i, ''));
  const host = web[1].toLowerCase();
  const rest = tidy(web[2]).replace(/^\/+/, '');
  return `${host}/${host === 'github.com' ? rest.toLowerCase() : rest}`;
}

/** The store key from its two parts. */
export const keyOf = (home, inside) => createHash('sha256').update(['imperium-plan-key/1', home, inside].join('\n')).digest('hex').slice(0, 32);

/** The key of a plan folder, the same in every worktree and clone of its repository. An error when Git does not answer. */
export function planKey(dir) {
  const real = attempt(() => realPath(dir));
  if (!real.ok) return err(`no plan directory ${dir}`);
  const place = worktreeOf(dir);
  if (!place.ok) return place;
  const at = place.value;
  if (!at) return ok(keyOf(real.value, ''));
  const url = git(dir, 'config', '--get', 'remote.origin.url');
  if (!url.ok && url.status !== 1) return err(`Git does not say where ${dir} comes from: ${url.error}`); // 1: there is no origin
  return ok(keyOf(url.ok && url.value ? normalUrl(url.value) : at.commonDir, path.posix.relative(at.top, real.value) || '.'));
}

const SCHEMA = `
CREATE TABLE meta (name TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
CREATE TABLE claims (
  seq INTEGER PRIMARY KEY,
  node TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('active', 'handed-in', 'released', 'taken-over')),
  token_hash TEXT NOT NULL UNIQUE,
  holder TEXT NOT NULL,
  host TEXT NOT NULL,
  session TEXT NOT NULL,
  worktree TEXT NOT NULL,
  branch TEXT NOT NULL,
  taken_at TEXT NOT NULL,
  renewed_at TEXT NOT NULL,
  ended_at TEXT,
  end_note TEXT,
  announced_pr TEXT,
  updates INTEGER NOT NULL DEFAULT 0,
  risk_level INTEGER,
  risk_reasons TEXT,
  no_builds INTEGER NOT NULL DEFAULT 0,
  extra TEXT NOT NULL DEFAULT '{}'
) STRICT;
CREATE UNIQUE INDEX one_active_claim_per_node ON claims (node) WHERE state = 'active';
CREATE UNIQUE INDEX one_active_claim_per_worktree ON claims (worktree) WHERE state = 'active';
CREATE TABLE outcomes (
  seq INTEGER PRIMARY KEY,
  claim INTEGER NOT NULL REFERENCES claims (seq),
  node TEXT NOT NULL,
  repo TEXT NOT NULL,
  reason TEXT NOT NULL,
  conflict_round INTEGER,
  recorded_at TEXT NOT NULL,
  UNIQUE (claim, repo)
) STRICT;
`;

const unusable = (file, why) => ({ ...err(`the claim store ${file} cannot be used: ${why}. No claim was changed`), exit: STORE_EXIT, data: { code: 'store-unusable', file } });

/** Judge a store by its first 100 bytes, without opening it, so that a newer one is never touched: '' or what is wrong. */
function headerProblem(file) {
  const head = Buffer.alloc(100);
  const fd = fs.openSync(file, 'r');
  const size = attempt(() => fs.readSync(fd, head, 0, 100, 0));
  fs.closeSync(fd);
  if (size.ok && size.value === 0) return ''; // just created by another process
  if (!size.ok || size.value < 100 || head.toString('latin1', 0, 16) !== 'SQLite format 3\0') return 'it is damaged (claim reset puts it aside)';
  if (head.readUInt32BE(68) !== APPLICATION_ID) return 'it is not a claim store';
  const version = head.readUInt32BE(60);
  if (version > USER_VERSION) return `it has version ${version}, and this tool knows only ${USER_VERSION}; update Imperium-Tools`;
  return version === USER_VERSION ? '' : 'it is damaged (claim reset puts it aside)';
}

/**
 * Run fn(db) in one write transaction, committed when fn returns an ok Result. A missing store is created closed when
 * `create` is set; otherwise fn is not called and the value is null.
 */
export function withStore(env, key, fn, { create = false } = {}) {
  const file = storeFile(env, key);
  const there = attempt(() => fs.statSync(file, { throwIfNoEntry: false }));
  if (!there.ok) return unusable(file, there.error);
  if (!there.value && !create) return ok(null);
  if (there.value) {
    const problem = attempt(() => headerProblem(file));
    if (!problem.ok || problem.value) return unusable(file, problem.ok ? problem.value : problem.error);
  }
  let db;
  let result;
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    const { DatabaseSync } = process.getBuiltinModule('node:sqlite');
    db = new DatabaseSync(file);
    db.exec(`PRAGMA busy_timeout = ${BUSY_MS}; PRAGMA foreign_keys = ON;`);
    db.exec('BEGIN IMMEDIATE');
    if (db.prepare('SELECT count(*) AS n FROM sqlite_schema').get().n === 0) {
      db.exec(`${SCHEMA} PRAGMA application_id = ${APPLICATION_ID}; PRAGMA user_version = ${USER_VERSION};`);
      const put = db.prepare('INSERT INTO meta (name, value) VALUES (?, ?)');
      put.run('protocol', 'imperium-plan-next/1');
      put.run('state', 'closed');
    }
    result = fn(db);
    // A refusal from a new store keeps the store, so that it stays visibly closed.
    db.exec(result.ok || result.data?.code === 'store-closed' ? 'COMMIT' : 'ROLLBACK');
  } catch (e) {
    attempt(() => db?.exec('ROLLBACK'));
    result = unusable(file, clean(e instanceof Error ? e.message : String(e)));
  }
  attempt(() => db?.close());
  return result;
}

/** Put a store aside, never deleting it. Returns the new name, or null when there was none. */
export function putAside(env, key, now) {
  const file = storeFile(env, key);
  if (!fs.existsSync(file)) return ok(null);
  const moved = attempt(() => {
    for (let n = 0; ; n += 1) {
      const target = `${file}.aside-${now.toISOString().slice(0, 19).replace(/[-:]/g, '')}${n ? `-${n}` : ''}`;
      if (fs.existsSync(target)) continue;
      fs.renameSync(file, target);
      if (fs.existsSync(`${file}-journal`)) fs.renameSync(`${file}-journal`, `${target}-journal`);
      return target;
    }
  });
  return moved.ok ? moved : unusable(file, moved.error);
}

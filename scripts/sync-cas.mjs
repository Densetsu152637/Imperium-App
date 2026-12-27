#!/usr/bin/env node
// sidecars/cas is a pinned copy of the CAS package of Imperium-Tools: never edit it here.
//   node scripts/sync-cas.mjs vX.Y.Z             take the copy at that tag and write the lock
//   node scripts/sync-cas.mjs --check            compare the copy with the lock, then with the tag
//   node scripts/sync-cas.mjs --check --offline  compare the copy with the lock only
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const REPO = 'https://github.com/Densetsu152637/Imperium-Tools';
const FOLDER = 'plugins/imperium-cas/tools/cas';
const COPY = 'sidecars/cas';
const LOCK = 'sidecars/cas.lock.json';
const PICKED = /^(src\/imperium_cas\/[^/]+\.py|pyproject\.toml|uv\.lock|\.python-version)$/;

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

function git(cwd, ...args) {
  return execFileSync('git', args, { cwd, maxBuffer: 16 * 1024 * 1024 });
}

// Every entry under the copy that is not a folder. The environment uv makes and Python's caches are
// left out here; `tracked` still sees one that was committed.
function present(root, at = '') {
  const folder = join(root, COPY, at);
  if (!existsSync(folder)) return [];
  return readdirSync(folder, { withFileTypes: true }).flatMap((entry) => {
    const path = at ? `${at}/${entry.name}` : entry.name;
    if (!entry.isDirectory()) return [{ path, regular: entry.isFile() }];
    if (entry.name === '__pycache__' || path === '.venv') return [];
    return present(root, path);
  });
}

function tracked(root) {
  if (!existsSync(join(root, '.git'))) return [];
  return git(root, 'ls-files', '-z', '--', COPY)
    .toString()
    .split('\0')
    .filter(Boolean)
    .map((path) => path.slice(COPY.length + 1));
}

function readLock(root) {
  return JSON.parse(readFileSync(join(root, LOCK), 'utf8'));
}

// What differs between the copy and the lock; needs no network.
export function checkCopy(root) {
  const lock = readLock(root);
  const problems = [];
  if (lock.repo !== REPO) problems.push(`${LOCK}: repo is not ${REPO}`);
  const pinned = new Map(Object.entries(lock.files ?? {}));
  if (pinned.size === 0) problems.push(`${LOCK}: no files`);
  const found = present(root);
  const names = new Set([...found.map((entry) => entry.path), ...tracked(root)]);
  for (const path of names) {
    if (!pinned.has(path)) problems.push(`${COPY}/${path}: not in the pin list`);
  }
  for (const [path, hash] of pinned) {
    const entry = found.find((candidate) => candidate.path === path);
    if (!entry) problems.push(`${COPY}/${path}: missing`);
    else if (!entry.regular) problems.push(`${COPY}/${path}: not a regular file`);
    else if (sha256(readFileSync(join(root, COPY, path))) !== hash) {
      problems.push(`${COPY}/${path}: differs from the pin`);
    }
  }
  return problems;
}

// The picked files of `tag` in `source`, as `{commit, files: Map(path, bytes)}`.
function fetchTag(source, tag) {
  if (!/^v\d+\.\d+\.\d+$/.test(tag)) throw new Error(`not a release tag: ${tag}`);
  const temp = mkdtempSync(join(tmpdir(), 'sync-cas-'));
  try {
    git(temp, 'init', '--quiet', '--bare');
    git(temp, 'fetch', '--quiet', '--depth', '1', '--no-tags', source, `refs/tags/${tag}`);
    const commit = git(temp, 'rev-parse', 'FETCH_HEAD^{commit}').toString().trim();
    const paths = git(temp, 'ls-tree', '-r', '-z', '--name-only', commit, '--', `${FOLDER}/`)
      .toString()
      .split('\0')
      .filter(Boolean)
      .map((path) => path.slice(FOLDER.length + 1))
      .filter((path) => PICKED.test(path))
      .sort();
    if (paths.length === 0) throw new Error(`${tag} holds no files in ${FOLDER}`);
    const files = new Map(
      paths.map((path) => [path, git(temp, 'cat-file', 'blob', `${commit}:${FOLDER}/${path}`)]),
    );
    return { commit, files };
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
}

// What differs between the lock and the tag it names.
export function checkTag(root, source = REPO) {
  const lock = readLock(root);
  const { commit, files } = fetchTag(source, lock.tag);
  const problems = [];
  if (commit !== lock.commit) problems.push(`${lock.tag} is ${commit}, the lock says ${lock.commit}`);
  const pinned = lock.files ?? {};
  for (const path of new Set([...Object.keys(pinned), ...files.keys()])) {
    if (!files.has(path)) problems.push(`${path}: pinned but not in ${lock.tag}`);
    else if (pinned[path] !== sha256(files.get(path))) {
      problems.push(`${path}: the pin differs from ${lock.tag}`);
    }
  }
  return problems;
}

export function sync(root, tag, source = REPO) {
  const { commit, files } = fetchTag(source, tag);
  for (const { path } of present(root)) rmSync(join(root, COPY, path), { force: true });
  const hashes = {};
  for (const [path, bytes] of files) {
    const target = join(root, COPY, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, bytes);
    hashes[path] = sha256(bytes);
  }
  const lock = { repo: REPO, tag, commit, files: hashes };
  writeFileSync(join(root, LOCK), `${JSON.stringify(lock, null, 2)}\n`);
}

function main(args) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  if (args[0] !== '--check') {
    if (args.length !== 1) throw new Error('usage: sync-cas.mjs <tag> | --check [--offline]');
    sync(root, args[0]);
    return;
  }
  let problems = checkCopy(root);
  if (problems.length === 0 && !args.includes('--offline')) problems = checkTag(root);
  if (problems.length > 0) throw new Error(`the CAS pin check failed:\n  ${problems.join('\n  ')}`);
  console.log('the CAS copy equals its pin');
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}

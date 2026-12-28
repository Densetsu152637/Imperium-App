#!/usr/bin/env node
// Doctrine's pinned copy of the tools whose source is the public repository Imperium-Tools. Fix a tool there, release
// it, then update the copy here; do not edit the copied files.
//
//   node scripts/tools-sync.mjs                      check the copy against scripts/imperium-tools.lock.json (no network)
//   node scripts/tools-sync.mjs --verify             also compare the copy and the lock with the tag (needs network)
//   node scripts/tools-sync.mjs --version <x.y.z>    copy that release and rewrite the lock
//   --root <dir>                                     the checkout to work on; by default the one holding this script
//
// Exit 0: passed or updated; 1: the copy, the lock or the source disagree, or the source cannot be read; 2: usage.
// CI also runs this file as it is on the base branch, so it imports nothing but Node.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, posix, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const REPOSITORY = 'Densetsu152637/Imperium-Tools';
export const LOCK = 'scripts/imperium-tools.lock.json';
const SCHEMA = 'imperium-tools-lock/1';
const REMOTE = `https://github.com/${REPOSITORY}.git`;
const SOURCE = 'plugins/imperium-tools/tools';
const DESTINATION = 'scripts';
/** What is copied, relative to `SOURCE` and `DESTINATION`. A directory is copied whole and may hold nothing else. */
const HISTORICAL_COPY = Object.freeze({
  files: Object.freeze(['plan.mjs', 'usage-report.mjs', 'changelog-assemble.mjs']),
  directories: Object.freeze(['plan', 'changelog-assemble']),
});
const EXPANDED_TOOLS = Object.freeze(['context', 'retire', 'fresh-base', 'merge-train', 'publish-check']);
const EXPANDED_COPY = Object.freeze({
  files: Object.freeze([...HISTORICAL_COPY.files, ...EXPANDED_TOOLS.map((name) => name + '.mjs'), 'find-program.mjs']),
  directories: Object.freeze([...HISTORICAL_COPY.directories, ...EXPANDED_TOOLS, 'lib']),
});
const FIX = `Change this in ${REPOSITORY}, release it, then run node scripts/tools-sync.mjs --version <x.y.z>.`;
const VERSION = /^\d+\.\d+\.\d+$/;
const COMMIT = /^[0-9a-f]{40}$/;
const HASH = /^[0-9a-f]{64}$/;

const ok = (value) => ({ ok: true, value });
const fail = (...error) => ({ ok: false, error });
const attempt = (label, run) => {
  try {
    return ok(run());
  } catch (error) {
    return fail(`${label}: ${String(error.stderr || error.message).trim()}`);
  }
};

/** SHA-256 with CRLF read as LF, so a checkout that converts line endings hashes like the source. */
export const hashOf = (bytes) =>
  createHash('sha256').update(bytes.toString('latin1').replaceAll('\r\n', '\n'), 'latin1').digest('hex');

// The tag version selects a layout defined here, so lock entries cannot grant paths.
const scopeForVersion = (version) => {
  if (typeof version !== 'string' || !VERSION.test(version)) return null;
  const [major, minor] = version.split('.').map(Number);
  return major > 0 || minor >= 3 ? EXPANDED_COPY : HISTORICAL_COPY;
};

const isInDirectory = (path, name) => path.startsWith(`${DESTINATION}/${name}/`);

const isCopiedPath = (path, scope) =>
  !path.includes('\\') && !path.endsWith('/') && posix.normalize(path) === path &&
  (scope.files.some((name) => path === `${DESTINATION}/${name}`) ||
    scope.directories.some((name) => isInDirectory(path, name)));

const missingRoots = (paths, scope) => [
  ...scope.files.filter((name) => !paths.includes(`${DESTINATION}/${name}`)),
  ...scope.directories.filter((name) => !paths.some((path) => isInDirectory(path, name))),
];

const sourceOf = (destination) => `${SOURCE}${destination.slice(DESTINATION.length)}`;

const entryErrors = ([path, entry], scope) => {
  if (!isCopiedPath(path, scope)) return [`${LOCK}: ${path} is not a copied path`];
  if (entry?.source !== sourceOf(path)) return [`${LOCK}: ${path} must have the source ${sourceOf(path)}`];
  return HASH.test(entry.sha256) ? [] : [`${LOCK}: ${path} has no SHA-256`];
};

/**
 * Read the lock under `root` and validate it against the copied layout for its version.
 * Return the parsed lock on success or a failure Result with read or validation errors.
 */
export const readLock = (root) => {
  const read = attempt(LOCK, () => JSON.parse(readFileSync(join(root, LOCK), 'utf8')));
  if (!read.ok) return read;
  const lock = read.value;
  if (lock?.schema !== SCHEMA) return fail(`${LOCK}: schema must be ${SCHEMA}`);
  if (lock.repository !== REPOSITORY) return fail(`${LOCK}: repository must be ${REPOSITORY}`);
  const scope = scopeForVersion(lock.version);
  if (!scope || !COMMIT.test(lock.commit)) return fail(`${LOCK}: version or commit is malformed`);
  const files = lock.files ?? {};
  const missing = missingRoots(Object.keys(files), scope)
    .map((name) => `${LOCK}: nothing is listed for ${DESTINATION}/${name}`);
  const errors = [...missing, ...Object.entries(files).flatMap((entry) => entryErrors(entry, scope))];
  return errors.length ? fail(...errors) : ok(lock);
};

/** Every file under `directory`, and every empty folder as `name/`: a submodule that is not checked out is one. */
const filesUnder = (root, directory) => {
  if (!existsSync(join(root, directory))) return [];
  const entries = readdirSync(join(root, directory), { withFileTypes: true });
  return entries.length
    ? entries.flatMap((entry) =>
        entry.isDirectory() ? filesUnder(root, `${directory}/${entry.name}`) : [`${directory}/${entry.name}`])
    : [`${directory}/`];
};

/**
 * Check the copy under `root` against its lock without reading the release tag.
 * Return the lock on success or a failure Result for an invalid lock, mismatched file or extra file in a copied directory.
 */
export const checkCopy = (root) => {
  const lock = readLock(root);
  if (!lock.ok) return lock;
  const { files, version } = lock.value;
  const errors = Object.entries(files).flatMap(([path, { sha256 }]) => {
    const read = attempt(path, () => readFileSync(join(root, path)));
    if (!read.ok) return [`${path}: missing. ${FIX}`];
    return hashOf(read.value) === sha256 ? [] : [`${path}: differs from the lock. ${FIX}`];
  });
  const extra = scopeForVersion(version).directories
    .flatMap((name) => filesUnder(root, `${DESTINATION}/${name}`))
    .filter((path) => !Object.hasOwn(files, path))
    .map((path) => `${path}: not in the lock. ${FIX}`);
  return errors.length + extra.length ? fail(...errors, ...extra) : lock;
};

/** Git sets GIT_DIR and others inside hooks, and they override `-C`: no call may see any of them. */
const gitEnv = () => Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^GIT_/i.test(name)));
const git = (directory, ...args) =>
  execFileSync('git', ['-C', directory, ...args], { env: gitEnv(), stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 64 * 1024 * 1024 });

/** Fetch `main` and the release tag into a temporary bare repository, and hand `use` the tag's commit and files. */
const withRelease = (version, scope, remote, use) => {
  const directory = mkdtempSync(join(tmpdir(), 'tools-sync-'));
  try {
    const fetched = attempt(`cannot read v${version} of ${REPOSITORY}`, () => {
      git(directory, 'init', '--bare', '--quiet');
      git(directory, 'fetch', '--quiet', '--no-tags', remote,
        '+refs/heads/main:refs/heads/main', `+refs/tags/v${version}:refs/tags/v${version}`);
      return git(directory, 'rev-parse', '--verify', `refs/tags/v${version}^{commit}`).toString().trim();
    });
    if (!fetched.ok) return fetched;
    const commit = fetched.value;
    const onMain = attempt(`v${version} is not on main of ${REPOSITORY}`, () =>
      git(directory, 'merge-base', '--is-ancestor', commit, 'refs/heads/main'));
    if (!onMain.ok) return onMain;
    const release = attempt(`cannot read files for v${version}`, () => {
      const roots = [...scope.files, ...scope.directories].map((name) => `${SOURCE}/${name}`);
      const listed = git(directory, 'ls-tree', '-r', '-z', commit, '--', ...roots).toString().split('\0').filter(Boolean);
      const files = listed.map((line) => {
        const [meta, source] = line.split('\t');
        const [mode, , id] = meta.split(' ');
        if (!mode.startsWith('100')) throw new Error(`${source} is not a plain file`);
        const path = `${DESTINATION}${source.slice(SOURCE.length)}`;
        return { path, source, bytes: git(directory, 'cat-file', 'blob', id) };
      });
      return { commit, files: files.sort((a, b) => (a.path < b.path ? -1 : 1)) };
    });
    if (!release.ok) return release;
    const paths = release.value.files.map(({ path }) => path);
    const missing = missingRoots(paths, scope).map((name) => `the release has no ${SOURCE}/${name}`);
    const outside = paths.filter((path) => !isCopiedPath(path, scope))
      .map((path) => `${path} is not a copied path`);
    if (missing.length || outside.length) return fail(...missing, ...outside);
    return attempt(`cannot copy v${version}`, () => use(release.value));
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
};

const lockEntries = (files) =>
  Object.fromEntries(files.map(({ path, source, bytes }) => [path, { source, sha256: hashOf(bytes) }]));

/**
 * Check the copy under `root` and compare its lock with the tagged release on `remote`'s main branch.
 * Return the lock on success or a failure Result if either check fails.
 */
export const verifyCopy = (root, { remote = REMOTE } = {}) => {
  const local = checkCopy(root);
  if (!local.ok) return local;
  const lock = local.value;
  const compared = withRelease(lock.version, scopeForVersion(lock.version), remote, ({ commit, files }) => {
    if (commit !== lock.commit) return [`v${lock.version} is ${commit}, but the lock names ${lock.commit}`];
    const expected = lockEntries(files);
    const paths = new Set([...Object.keys(expected), ...Object.keys(lock.files)]);
    return [...paths]
      .filter((path) => expected[path]?.sha256 !== lock.files[path]?.sha256)
      .map((path) => `${path}: differs from v${lock.version}. ${FIX}`);
  });
  if (!compared.ok) return compared;
  return compared.value.length ? fail(...compared.value) : ok(lock);
};

/**
 * Copy `version` from `remote` into `root` and rewrite the lock after reading every required release root.
 * Return the new lock on success or a failure Result if the version, release or write fails.
 */
export const updateCopy = (root, version, { remote = REMOTE } = {}) => {
  const scope = scopeForVersion(version);
  if (!scope) return fail(`not a release version: ${version}`);
  return withRelease(version, scope, remote, ({ commit, files }) => {
    const lock = { schema: SCHEMA, repository: REPOSITORY, version, commit, files: lockEntries(files) };
    scope.directories.forEach((name) => rmSync(join(root, DESTINATION, name), { recursive: true, force: true }));
    files.forEach(({ path, bytes }) => {
      mkdirSync(dirname(join(root, path)), { recursive: true });
      writeFileSync(join(root, path), bytes);
    });
    writeFileSync(join(root, LOCK), `${JSON.stringify(lock, null, 2)}\n`);
    return lock;
  });
};

const USAGE = 'usage: node scripts/tools-sync.mjs [--verify | --version <x.y.z>] [--root <dir>]';

const parseArgs = (argv) => {
  const options = { root: resolve(dirname(fileURLToPath(import.meta.url)), '..'), mode: 'check' };
  for (let index = 0; index < argv.length; index += 1) {
    const [flag, value] = [argv[index], argv[index + 1]];
    if (flag === '--verify' && options.mode === 'check') options.mode = 'verify';
    else if (flag === '--version' && options.mode === 'check' && value) {
      Object.assign(options, { mode: 'update', version: value });
      index += 1;
    } else if (flag === '--root' && value) {
      options.root = resolve(value);
      index += 1;
    } else return fail(USAGE);
  }
  return ok(options);
};

const MODES = {
  check: ({ root }) => checkCopy(root),
  verify: ({ root }) => verifyCopy(root),
  update: ({ root, version }) => updateCopy(root, version),
};

export const main = (argv) => {
  const options = parseArgs(argv);
  if (!options.ok) return { code: 2, out: options.error.join('\n') };
  const result = MODES[options.value.mode](options.value);
  if (!result.ok) return { code: 1, out: result.error.join('\n') };
  const { version, commit, files } = result.value;
  return { code: 0, out: `tools-sync ${options.value.mode}: ${Object.keys(files).length} files of ${REPOSITORY} v${version} (${commit})` };
};

/** Real paths on both sides, so that a start through a linked folder still runs. */
const startedDirectly = () => {
  const started = attempt('start', () => realpathSync(resolve(process.argv[1] ?? '')) === realpathSync(fileURLToPath(import.meta.url)));
  return Boolean(process.argv[1]) && started.ok && started.value;
};

if (startedDirectly()) {
  const { code, out } = main(process.argv.slice(2));
  process.stdout.write(`${out}\n`);
  process.exitCode = code;
}

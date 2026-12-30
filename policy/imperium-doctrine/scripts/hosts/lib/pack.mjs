// The pack builder (DCT-XHOST XH4): builds one package per host from the core plus the host registry.
//   selection  a file is packaged when its lane is core or the host's lane (or it is in the registry `include` list,
//              or it is a runtime file such as the personalities), unless the registry `exclude` list names it (F32)
//   rewrite    for hosts that do not load a Claude plugin, a `${CLAUDE_PLUGIN_ROOT}/x` link becomes a relative link, and
//              a link to a file the package does not hold becomes plain text, so no packaged link points nowhere
//   adapters   per-host generated files (the skill stubs of the generic adapter), see scripts/hosts/adapters
//   lock       generated.lock lists the SHA-256 of every packaged file; verifyLock checks a package against it
// Claude Code installs read the plugin tree itself, so its package is the lane selection copied byte for byte.
import { createHash } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { listFiles } from '../../check-docs/files.mjs';
import { laneOf } from '../../check-docs/lanes.mjs';
import { adapterFiles } from '../adapters/index.mjs';
import { knownPaths, rewriteLinks } from './links.mjs';
import { inPackage } from './registry.mjs';
import { portableText } from './portable-text.mjs';

export { knownPaths, resolveLink, rewriteLinks } from './links.mjs';

export const LOCK_NAME = 'generated.lock';
const LOCK_SCHEMA = 'doctrine-pack/1';
// Host status values accepted by the v1 lock format, as defined in hosts/host.schema.json.
const LOCK_STATUSES = ['verified live', 'offline only', 'unverified'];
/** Shared runtime paths that every package carries, including scripts whose default lane is Claude. */
const RUNTIME = [
  'LICENSE',
  'personalities',
  'scripts/context.mjs',
  'scripts/context',
  'scripts/lib',
  'scripts/find-program.mjs',
  'scripts/hooks/context-hint.mjs',
  'scripts/hooks/context-output.mjs',
  'scripts/hooks/context-restore.mjs',
  'scripts/pursue/result.mjs',
  'scripts/pursue/ledger.mjs',
  'scripts/pursue/ledger-seed.mjs',
  'scripts/pursue-ledger.mjs',
  'scripts/pursue-checkin.mjs',
  'scripts/pursue/check-in',
];

export const sha256 = (buf) => createHash('sha256').update(buf).digest('hex');
const under = (list, p) => list.some((e) => p === e || p.startsWith(`${e}/`));

function readPackageLock(dir) {
  const file = join(dir, LOCK_NAME);
  if (!lstatSync(file, { throwIfNoEntry: false })?.isFile()) return null;
  try {
    return JSON.parse(readFileSync(file, 'utf8'));
  } catch (error) {
    if (error instanceof SyntaxError || error.code === 'ENOENT') return null;
    throw error;
  }
}

function packageHashes(dir) {
  const lock = readPackageLock(dir);
  if (lock?.schema !== LOCK_SCHEMA || lock.host !== basename(dir) || !LOCK_STATUSES.includes(lock.status)) return null;
  if (!Number.isSafeInteger(lock.rewritten) || lock.rewritten < 0) return null;
  if (![lock.generated, lock.missingInclude].every((paths) =>
    Array.isArray(paths) && paths.every((path) => typeof path === 'string'))) return null;
  if (!Array.isArray(lock.unlinked) || !lock.unlinked.every((link) =>
    typeof link?.file === 'string' && typeof link.target === 'string')) return null;
  const { files } = lock;
  return files && typeof files === 'object' && !Array.isArray(files) ? files : null;
}

/** Require the package's exact inventory before excluding it from source or replacing it. */
function isGeneratedPackage(dir) {
  const hashes = packageHashes(dir);
  if (!hashes) return false;
  const paths = packagePaths(dir, { includeEmptyDirectories: true });
  if (!paths.length || paths.length !== Object.keys(hashes).length) return false;
  // Enumerate from disk. Do not open paths supplied by the lock.
  return paths.every((path) => {
    const file = join(dir, path);
    return Object.hasOwn(hashes, path) && lstatSync(file).isFile() && sha256(readFileSync(file)) === hashes[path];
  });
}

function* ancestors(dir) {
  let current = dir;
  for (;;) {
    yield current;
    const parent = dirname(current);
    if (parent === current) return;
    current = parent;
  }
}

function containingPackage(dir) {
  // Resolve the nearest ancestor that exists so a junction or symlink cannot hide an enclosing package.
  const existing = ancestors(dirname(resolve(dir))).find((path) => lstatSync(path, { throwIfNoEntry: false }));
  return existing ? ancestors(realpathSync(existing)).find(isGeneratedPackage) : undefined;
}

function sourceFiles(root) {
  const files = listFiles(root);
  const outputDirs = [];
  const lockPaths = files.filter((path) => path.endsWith(`/${LOCK_NAME}`));
  // Check outer packages first, so nested locks from old contaminated builds need no separate verification.
  for (const path of lockPaths.toSorted((first, second) => first.length - second.length)) {
    const dir = dirname(path);
    if (!under(outputDirs, dir) && isGeneratedPackage(join(root, dir))) outputDirs.push(dir);
  }
  return files.filter((path) => !under(outputDirs, path));
}

/** The repository files of `host`'s package, as root-relative posix paths, plus include entries that matched nothing. */
export function selectFiles(host, root) {
  const files = sourceFiles(root);
  const chosen = files.filter((f) => {
    const lane = () => (under(RUNTIME, f) ? 'core' : laneOf(f, f.endsWith('.md') ? readFileSync(join(root, f), 'utf8') : null));
    return inPackage(host, f, lane);
  });
  const missingInclude = host.package.include.filter((e) => !files.some((f) => f === e || f.startsWith(`${e}/`)));
  return { files: chosen.sort(), missingInclude };
}

/** Build the package of `host` into `<out>/<host.id>`; returns { dir, lock }. Refuses output inside a generated package or replacement of source or unverified output. */
export function buildPackage(host, { root, out, tiers = null }) {
  const dir = join(out, host.id);
  const { contents, metadata } = renderPackage(host, { root, tiers });
  const ancestor = containingPackage(dir);
  if (ancestor) throw new Error(`${dir} is inside a verified generated package at ${ancestor}; refusing to build there`);
  const target = lstatSync(dir, { throwIfNoEntry: false });
  if (target) {
    if (!target.isDirectory() || !isGeneratedPackage(dir)) {
      throw new Error(`${dir} is not a verified generated package; refusing to clear it`);
    }
    const source = relative(realpathSync(dir), realpathSync(root));
    const sourceOutsideTarget = isAbsolute(source) || source === '..' || source.startsWith(`..${sep}`);
    if (!sourceOutsideTarget) throw new Error(`${dir} contains the source root; refusing to clear it`);
    rmSync(dir, { recursive: true, force: true });
  }
  const hashes = {};
  for (const path of [...contents.keys()].sort()) {
    const target = join(dir, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, contents.get(path));
    hashes[path] = sha256(contents.get(path));
  }
  const lock = { ...metadata, files: hashes };
  writeFileSync(join(dir, LOCK_NAME), `${JSON.stringify(lock, null, 2)}\n`);
  return { dir, lock };
}

/** Render the exact package bytes and lock metadata without writing a build directory. */
export function renderPackage(host, { root, tiers = null }) {
  const { files, missingInclude } = selectFiles(host, root);
  const plugin = host.entry.mode === 'plugin';
  const contents = new Map(files.map((path) => {
    const bytes = readFileSync(join(root, path));
    return [path, !plugin && path.endsWith('.md') ? Buffer.from(portableText(bytes.toString(), path, host)) : bytes];
  }));
  const generated = [];
  for (const [path, body] of adapterFiles(host, contents, { root, tiers })) { contents.set(path, Buffer.from(body, 'utf8')); generated.push(path); }
  const known = knownPaths([...contents.keys()]);
  const unlinked = [];
  let rewritten = 0;
  if (!plugin) {
    for (const [path, buf] of contents) {
      if (!path.endsWith('.md')) continue;
      const r = rewriteLinks(buf.toString('utf8'), path, known);
      if (r.text === buf.toString('utf8')) continue;
      contents.set(path, Buffer.from(r.text, 'utf8'));
      rewritten += r.rewritten;
      for (const t of r.unlinked) unlinked.push({ file: path, target: t.replace('${CLAUDE_PLUGIN_ROOT}/', '') });
    }
  }
  const metadata = { schema: LOCK_SCHEMA, host: host.id, status: host.status, rewritten, unlinked, generated: generated.sort(), missingInclude };
  return { contents, metadata };
}

/** Packaged files under `dir` as posix paths, the lock file excluded. */
export function packaged(dir) {
  return packagePaths(dir);
}

function packagePaths(dir, { includeEmptyDirectories = false } = {}) {
  const out = [];
  const walk = (d, prefix) => {
    const entries = readdirSync(d, { withFileTypes: true });
    if (includeEmptyDirectories && prefix && !entries.length) out.push(`${prefix}/`);
    for (const e of entries) {
      const rel = prefix ? `${prefix}/${e.name}` : e.name;
      if (e.isDirectory()) walk(join(d, e.name), rel);
      else if (rel !== LOCK_NAME) out.push(rel);
    }
  };
  walk(dir, '');
  return out.sort();
}

/** Check a package directory against its generated.lock; returns a list of problems, empty when it matches. */
export function verifyLock(dir) {
  const lockFile = join(dir, LOCK_NAME);
  if (!existsSync(lockFile)) return [`${LOCK_NAME}: missing`];
  const lock = JSON.parse(readFileSync(lockFile, 'utf8'));
  const problems = [];
  for (const [path, hash] of Object.entries(lock.files)) {
    const file = join(dir, path);
    if (!existsSync(file)) problems.push(`${path}: listed in the lock but missing`);
    else if (sha256(readFileSync(file)) !== hash) problems.push(`${path}: hash differs from the lock`);
  }
  for (const path of packaged(dir)) if (!(path in lock.files)) problems.push(`${path}: not in the lock`);
  return problems;
}

// Only matched standalone files can change. Save a private undo record before the first change.
import { randomUUID } from 'node:crypto';
import { lstatSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { currentPersonality } from '../../hooks/lib/personality-aliases.mjs';
import { MANIFEST_NAME, verifyInstall } from './install.mjs';
import { sha256 } from './pack.mjs';

const agent = /^\.codex\/agents\/doctrine-[a-z0-9-]+\.toml$/;
const stub = /^\.agents\/skills\/([a-z0-9-]+)\/SKILL\.md$/;
const homeStub = /^\.agents\/skills\/doctrine-[a-z0-9-]+\/SKILL\.md$/;
const loader = '.codex/AGENTS.md';
const read = (path) => readFileSync(path, 'utf8');
const stat = (path) => lstatSync(path, { throwIfNoEntry: false });
const portable = (path) => path.replaceAll('\\', '/');
const backupPath = (id) => '.codex/doctrine-backups/' + id + '.json';

/** Resolve a validated relative name below a trusted root, rejecting links and non-directory ancestors. */
export async function checkPath(root, relative) {
  let path = root;
  const segments = relative.split('/');
  for (const [index, name] of segments.entries()) {
    path = join(path, name);
    const info = stat(path);
    if (info && (info.isSymbolicLink() || (index < segments.length - 1 && !info.isDirectory()))) {
      throw new Error('Unsafe path: ' + path);
    }
  }
  return path;
}

async function current(home, path) {
  const file = await checkPath(home, path);
  const info = stat(file);
  if (!info) return null;
  if (!info.isFile() || info.nlink !== 1) throw new Error('Expected an independent regular file: ' + file);
  const bytes = readFileSync(file);
  const text = bytes.toString('utf8');
  if (!bytes.equals(Buffer.from(text))) throw new Error('Expected UTF-8: ' + file);
  return text;
}

async function legacyFiles(root) {
  const path = await checkPath(root, MANIFEST_NAME);
  if (!stat(path)) return new Map();
  const manifest = JSON.parse(read(path));
  const problems = verifyInstall(root);
  if (manifest.host !== 'codex' || problems.length) throw new Error('Check legacy Codex installation: ' + problems.join(', '));
  const legacy = new Map();
  for (const name of Object.keys(manifest.files)) {
    const skill = stub.exec(name)?.[1];
    if (!skill && !agent.test(name)) continue;
    const text = read(join(root, name));
    const prefix = portable(root) + '/';
    if (skill) {
      const target = '.agents/skills/doctrine-' + skill + '/SKILL.md';
      legacy.set(target, text.replace('](../../../skills/', () => '](' + prefix + 'skills/'));
    } else {
      // Earlier packs stored root-relative paths and resolved ../ from profiles/.
      legacy.set(name, text.replace(/\]\((\.\.\/|(?:skills|guides|templates|workflows|profiles|learning|hosts|agents|local-paths)\/)/g,
        (_, start) => '](' + prefix + (start === '../' ? 'profiles/' : '') + start));
    }
  }
  return legacy;
}

async function instructions(home, old, pack) {
  const before = await current(home, loader);
  const root = portable(pack.dir);
  const entry = '[Doctrine AGENTS.md](' + root + '/AGENTS.md)';
  if (before === null) return { path: loader, before, after: '# Imperium Doctrine\n\nRead ' + entry + ' and follow it.\n' };
  if (!before.includes('[Doctrine AGENTS.md](' + old + '/AGENTS.md)') && !before.includes(entry)) {
    throw new Error('Merge your existing AGENTS.md manually before setup');
  }
  const after = before.replace(/\]\(([^)\r\n]+)\)/g, (link, path) => {
    const base = [old, root].find((dir) => path.startsWith(dir + '/'));
    if (!base) return link;
    const relative = path.slice(base.length + 1);
    if (relative.startsWith('personalities/')) {
      return '](' + root + '/personalities/' + currentPersonality(relative.slice('personalities/'.length)) + ')';
    }
    return relative === 'AGENTS.md' ? '](' + root + '/' + relative + ')' : link;
  }).replace('Doctrine skills are installed as `doctrine-<name>`',
    'Doctrine skills come from doctrine@imperium-local');
  for (const [, file] of after.matchAll(/\]\(([^)\r\n]+)\)/g)) {
    if (file.startsWith(root + '/personalities/') && !pack.files.includes(file.slice(root.length + 1))) {
      throw new Error('Missing selected personality: ' + file);
    }
  }
  return { path: loader, before, after };
}

async function changes(home, pack) {
  const old = await checkPath(home, '.codex/doctrine');
  const legacy = await legacyFiles(old);
  const plan = [await instructions(home, portable(old), pack)];
  const agents = pack.files.filter((path) => agent.test(path));
  if (!agents.length) throw new Error('Missing Codex agents');
  const paths = new Set([...legacy.keys(), ...agents]);
  for (const path of paths) {
    const before = await current(home, path);
    const after = agents.includes(path)
      ? read(join(pack.dir, path)).replaceAll('](../../', () => '](' + portable(pack.dir) + '/')
      : null;
    if (before === after) continue;
    if (before !== null && before !== legacy.get(path)) throw new Error('Preserving customized file: ' + path);
    plan.push({ path, before, after });
  }
  return plan.filter(({ before, after }) => before !== after);
}

async function writeChange(home, change) {
  const { path, before, after } = change;
  if (await current(home, path) !== before) throw new Error('File changed: ' + path);
  const file = join(home, path);
  if (after === null) return rmSync(file);
  mkdirSync(dirname(file), { recursive: true });
  const tmp = file + '.' + randomUUID();
  try {
    writeFileSync(tmp, after, { flag: 'wx', mode: 0o600 });
    renameSync(tmp, file);
  } finally {
    rmSync(tmp, { force: true });
  }
}

async function applyPlan(home, plan, id) {
  try {
    for (const change of plan) await writeChange(home, change);
  } catch (error) {
    throw new Error(error.message + '. Recover with --rollback ' + id, { cause: error });
  }
}

/** Preview a profile migration or persist the undo record and apply it. Reject conflicts before any edits. */
export async function migrate({ home, pack, apply }) {
  const plan = await changes(home, pack);
  const paths = plan.map(({ path }) => path);
  if (!apply || !plan.length) return { paths };
  const id = randomUUID();
  const file = await checkPath(home, backupPath(id));
  const records = plan.map(({ path, before, after }) => ({ path, before, hash: after === null ? null : sha256(after) }));
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  writeFileSync(file, JSON.stringify(records), { flag: 'wx', mode: 0o600 });
  await applyPlan(home, plan, id);
  return { paths, backup: id };
}

/** Restore matched files from a private backup, rejecting later edits. Can resume after interruption. */
export async function rollback({ home, id, apply }) {
  if (!/^[a-f0-9-]{36}$/.test(id)) throw new Error('Invalid backup ID');
  const records = JSON.parse(await current(home, backupPath(id)));
  const plan = [];
  for (const { path, before, hash } of records) {
    if (typeof path !== 'string' || !(path === loader || agent.test(path) || homeStub.test(path)) ||
        !(before === null || typeof before === 'string')) throw new Error('Invalid backup record');
    const live = await current(home, path);
    if (before === live) continue;
    if ((live === null ? null : sha256(live)) !== hash) throw new Error('File changed since migration: ' + path);
    plan.push({ path, before: live, after: before });
  }
  if (apply) await applyPlan(home, plan, id);
  return { paths: plan.map(({ path }) => path) };
}

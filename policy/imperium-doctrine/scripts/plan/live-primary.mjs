// Identity and byte-for-byte cutover checks for a live plan kept in the primary checkout.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { git, gitWith, realPath, worktreeOf } from './git.mjs';
import { HISTORY_FILE } from './history.mjs';
import { isPlanFile } from './plan-git.mjs';
import { attempt, err, ok } from './result.mjs';
import { hasTransaction } from './transaction.mjs';

export const PRIMARY_MODE = 'primary';
export const PRIMARY_BASE = 'main';
export const PRIMARY_BRANCH = 'refs/heads/main';
export const PRIMARY_MARKER_FORMAT = 2;
const OID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

export const isPrimary = (entry) => entry?.mode === PRIMARY_MODE;
export const validPrimaryEntry = (entry) => entry.base === PRIMARY_BASE && entry.branch === PRIMARY_BRANCH && typeof entry.auditBase === 'string' && OID.test(entry.auditBase);

export function primaryLocation(dir) {
  const at = worktreeOf(dir);
  if (!at.ok) return at;
  if (!at.value || at.value.gitDir !== at.value.commonDir) return err('a primary live plan needs the primary Git checkout');
  const branch = git(dir, 'symbolic-ref', '--quiet', 'HEAD');
  if (!branch.ok || branch.value !== PRIMARY_BRANCH) return err('the primary checkout must be on main to write the live plan');
  const physical = attempt(() => realPath(dir));
  if (!physical.ok) return physical;
  const inside = path.posix.relative(at.value.top, physical.value);
  if (!inside || inside === '..' || inside.startsWith('../') || path.posix.isAbsolute(inside)) return err('the primary live plan needs a folder inside the primary checkout');
  const valid = primaryFiles(physical.value);
  return valid.ok ? ok({ ...at.value, plan: physical.value, inside }) : valid;
}

export function matchesPrimaryMarker(entry, marker, at) {
  return marker?.format === PRIMARY_MARKER_FORMAT && isPrimary(marker) && marker.key === entry.key &&
    at.top === entry.worktree && at.plan === entry.plan && marker.inside === at.inside &&
    ['name', 'worktree', 'plan', 'base', 'branch', 'auditBase'].every((name) => marker[name] === entry[name]);
}

function primaryFiles(dir) {
  const inspected = attempt(() => {
    const kind = (name) => fs.lstatSync(path.join(dir, name), { throwIfNoEntry: false });
    return kind('plan.json')?.isFile() && kind(HISTORY_FILE)?.isFile() &&
      (kind('nodes')?.isDirectory() ?? true) && (kind('policy.json')?.isFile() ?? true);
  });
  return inspected.ok && inspected.value ? ok(null) : err('the primary plan needs regular plan files and a regular history file');
}

function cutoverFiles(dir) {
  return attempt(() => {
    const nodes = path.join(dir, 'nodes');
    const stat = fs.lstatSync(nodes, { throwIfNoEntry: false });
    if (stat && !stat.isDirectory()) return null;
    const names = (stat ? fs.readdirSync(nodes) : []).map((name) => `nodes/${name}`).filter(isPlanFile).sort();
    if (fs.lstatSync(path.join(dir, 'policy.json'), { throwIfNoEntry: false })) names.unshift('policy.json');
    return ['plan.json', HISTORY_FILE, ...names];
  });
}

/** Registration never copies or repairs files. Compare the staged graph and its original history under both plan locks. */
export function compareCutover(source, target) {
  if (hasTransaction(source) || hasTransaction(target)) return err('finish any interrupted plan transaction before registering the primary checkout');
  const compared = attempt(() => {
    const a = cutoverFiles(source);
    const b = cutoverFiles(target);
    if (!a.ok || !b.ok || !a.value || !b.value || JSON.stringify(a.value) !== JSON.stringify(b.value)) return err('the plan file sets differ or cannot be read');
    const graph = new Map();
    for (const name of a.value) {
      const [old, next] = [source, target].map((dir) => path.join(dir, name));
      if (![old, next].every((file) => fs.lstatSync(file).isFile())) return err(`${name} must be a regular file in both copies`);
      const bytes = fs.readFileSync(next);
      if (!fs.readFileSync(old).equals(bytes)) return err(`${name} differs between the two copies`);
      if (isPlanFile(name)) graph.set(name, bytes);
    }
    return ok(graph);
  });
  return compared.ok ? compared.value : compared;
}

function scopedEntries(at, args, format) {
  const qualify = (name) => `${at.inside}/${name}`;
  const paths = ['plan.json', 'policy.json', 'nodes', HISTORY_FILE].map(qualify);
  const result = gitWith(at.top, { noLazyFetch: true }, '--no-optional-locks', '--literal-pathspecs', ...args, '--', ...paths);
  if (!result.ok) return result;
  const entries = new Map();
  for (const row of result.value.split('\0').filter(Boolean)) {
    const tab = row.indexOf('\t');
    const full = row.slice(tab + 1);
    if (tab < 0 || !full.startsWith(`${at.inside}/`)) return err('Git returned a path outside the primary graph scope');
    const name = full.slice(at.inside.length + 1);
    if (name === HISTORY_FILE) return err('the private plan history must stay outside the primary commit and index');
    if (!isPlanFile(name)) continue;
    const oid = format.exec(row.slice(0, tab))?.[1];
    if (!oid || !OID.test(oid) || entries.has(name)) return err('the primary graph must use regular tracked files and ordinary index entries');
    entries.set(name, oid);
  }
  return ok(entries);
}

const sameEntries = (a, b) => a.size === b.size && [...a].every(([name, oid]) => b.get(name) === oid);
const blob = (bytes, algorithm) => createHash(algorithm).update(`blob ${bytes.length}\0`).update(bytes).digest('hex');

function matchesWriterBytes(graph, tree, algorithm) {
  return graph.size === tree.size && [...graph].every(([name, bytes]) => {
    const oid = tree.get(name);
    return oid === blob(bytes, algorithm) || oid === blob(Buffer.from(bytes.toString('utf8').replace(/\r\n/g, '\n')), algorithm);
  });
}

function gitNormalized(at, names) {
  const files = names.map((name) => `${at.inside}/${name}`);
  if (files.some((name) => /[\r\n]/.test(name) || name.startsWith('"'))) return err('the primary graph has a filename that cannot be verified');
  const hashed = gitWith(at.top, { input: `${files.join('\n')}\n`, noLazyFetch: true }, 'hash-object', '--stdin-paths');
  if (!hashed.ok) return hashed;
  const oids = hashed.value.trim().split(/\r?\n/);
  return oids.length === names.length ? ok(new Map(names.map((name, index) => [name, oids[index]]))) : err('Git did not verify every primary graph file');
}

function mainHead(at) {
  const branch = git(at.top, 'symbolic-ref', '--quiet', 'HEAD');
  return branch.ok && branch.value === PRIMARY_BRANCH
    ? git(at.top, 'rev-parse', '--verify', `${PRIMARY_BRANCH}^{commit}`)
    : err('the primary checkout must stay on main during registration');
}

const scopedIndex = (at) => scopedEntries(at, ['ls-files', '-v', '--stage', '-z'], /^H 100644 ([0-9a-f]+) 0$/);

/** Compare the committed tree, scoped index and exact staged graph before authorizing primary writes. */
export function verifyPrimaryBaseline(at, graph) {
  const head = mainHead(at);
  if (!head.ok) return head;
  const tree = scopedEntries(at, ['ls-tree', '-r', '-z', head.value], /^100644 blob ([0-9a-f]+)$/);
  if (!tree.ok) return tree;
  const index = scopedIndex(at);
  if (!index.ok) return index;
  if (!sameEntries(index.value, tree.value)) return err('the primary graph has staged changes; commit the exact graph before registration');
  const algorithm = head.value.length === 64 ? 'sha256' : 'sha1';
  const normalized = gitNormalized(at, [...graph.keys()]);
  if (!normalized.ok) return normalized;
  if (!sameEntries(normalized.value, tree.value) || !matchesWriterBytes(graph, tree.value, algorithm)) {
    return err('the primary graph differs from its committed snapshot; commit the exact graph before registration');
  }
  const finalIndex = scopedIndex(at);
  if (!finalIndex.ok) return finalIndex;
  const finalHead = mainHead(at);
  if (!finalHead.ok) return finalHead;
  return finalHead.value === head.value && sameEntries(finalIndex.value, tree.value)
    ? ok(null)
    : err('main or the graph index changed during registration; pause Git changes and retry');
}

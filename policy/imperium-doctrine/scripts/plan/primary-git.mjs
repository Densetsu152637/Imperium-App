// Git and filesystem observations for a primary-roadmap write. Git commands here are local.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { gitWith, realPath, worktreeOf } from './git.mjs';
import { attempt, err, ok } from './result.mjs';
import { TXN_FILE } from './transaction.mjs';

const MAIN = 'refs/heads/main';
const NODE = /^nodes\/[a-z0-9._-]+\.json$/;
// Not AUTO_MERGE: Git leaves it behind after a finished rebase, cherry-pick or revert, and each unfinished one has another file.
const OPERATION_FILES = [
  'index.lock', 'HEAD.lock', 'refs/heads/main.lock', 'MERGE_HEAD', 'MERGE_MSG', 'MERGE_AUTOSTASH',
  'SQUASH_MSG', 'CHERRY_PICK_HEAD', 'REVERT_HEAD', 'REBASE_HEAD', 'rebase-apply', 'rebase-merge', 'sequencer', 'BISECT_START',
];
const relative = (dir, file) => path.relative(dir, file).split(path.sep).join('/');
const graphFile = (name) => name === 'plan.json' || NODE.test(name);
const present = (file) => fs.lstatSync(file, { throwIfNoEntry: false });

export function localGit(top, args, input = '') {
  return gitWith(top, { input, noLazyFetch: true }, '--no-optional-locks', '--literal-pathspecs', ...args);
}

const entries = (text) => text.split('\0').filter(Boolean);

function mainTip(top) {
  const symbolic = localGit(top, ['symbolic-ref', '--quiet', 'HEAD']);
  if (symbolic.value?.trim() !== MAIN) return err('the primary roadmap requires HEAD on local main');
  const head = localGit(top, ['rev-parse', '--verify', MAIN + '^{commit}']);
  return head.ok ? ok(head.value.trim()) : head;
}

/** Capture the parent after obtaining the writer lock, before the command reads the graph. */
export function primaryAtLock(dir, live, token) {
  if (live.base !== 'main' || live.branch !== MAIN) return err('the primary roadmap identity must name local main');
  const worktree = worktreeOf(dir);
  if (!worktree.ok) return worktree;
  const real = attempt(() => ({ plan: realPath(live.plan), top: realPath(live.worktree), dir: realPath(dir) }));
  if (!real.ok) return real;
  const at = worktree.value;
  if (!at || at.gitDir !== at.commonDir || at.top !== real.value.top || real.value.plan !== real.value.dir) {
    return err('the primary roadmap is not in the configured primary Git checkout');
  }
  const inside = relative(at.top, real.value.dir);
  const head = mainTip(at.top);
  if (!head.ok) return head;
  const qualify = (name) => inside ? inside + '/' + name : name;
  const isGraphFile = (file) => {
    if (inside && !file.startsWith(inside + '/')) return false;
    return graphFile(inside ? file.slice(inside.length + 1) : file);
  };
  return ok({
    ...at, parent: head.value, dir: real.value.dir, token, qualify, isGraphFile, scope: [qualify('plan.json'), qualify('nodes')],
    marker: path.join(at.gitDir, 'imperium-plan-primary-commit.json'),
  });
}

/** Recheck the writer lock, the attached ref and pending Git or roadmap operations. */
export function checkPrimary(site, parent = site.parent, { allowTransaction = false } = {}) {
  const head = mainTip(site.top);
  if (!head.ok) return head;
  if (head.value !== parent) return err('local main moved during the roadmap edit');
  const state = attempt(() => {
    const pending = OPERATION_FILES.find((name) => present(path.join(site.gitDir, name)));
    return {
      pending: pending ?? (!allowTransaction && present(path.join(site.dir, TXN_FILE)) ? TXN_FILE : null),
      ownsLock: fs.readFileSync(path.join(site.dir, '.plan.lock'), 'utf8') === site.token,
    };
  });
  if (!state.ok) return state;
  if (!state.value.ownsLock) return err('the roadmap writer lock changed during the edit');
  if (state.value.pending) return err('a Git or roadmap operation is pending (' + state.value.pending + ')');
  return ok(null);
}

/** Read all graph bytes without following substituted symlinks or other nonregular files. */
export function primaryGraph(site) {
  const readGraph = attempt(() => {
    const read = (name) => fs.readFileSync(path.join(site.dir, name));
    const isFile = (kind) => kind?.isFile();
    const root = path.join(site.dir, 'nodes');
    const container = present(root);
    const plan = present(path.join(site.dir, 'plan.json'));
    if (!isFile(plan)) return err('primary plan.json is missing or is not a regular file');
    if (container && !container.isDirectory()) return err('primary nodes is not a directory');
    const names = container ? fs.readdirSync(root).filter((name) => name.endsWith('.json')) : [];
    const bad = names.find((name) => !graphFile('nodes/' + name) || !isFile(present(path.join(root, name))));
    if (bad) return err('primary roadmap has an unexpected node file: ' + bad);
    return ok(new Map(['plan.json', ...names.map((name) => 'nodes/' + name)].map((name) => [site.qualify(name), read(name)])));
  });
  return readGraph.ok ? readGraph.value : readGraph;
}

function filesInGit(site, args, syntax) {
  const response = localGit(site.top, [...args, '--', ...site.scope]);
  if (!response.ok) return response;
  const graph = entries(response.value).map((entry) => {
    const tab = entry.indexOf('\t');
    return [entry.slice(tab + 1), syntax.exec(entry.slice(0, tab))?.[1]];
  }).filter(([name]) => site.isGraphFile(name));
  return graph.some(([, oid]) => !oid)
    ? err('primary roadmap files must be regular tracked files with no assume-unchanged or skip-worktree flags')
    : ok(new Map(graph));
}

export const treeGraph = (site, head) => filesInGit(site, ['ls-tree', '-r', '-z', head], /^100644 blob ([a-f0-9]+)$/);
export const indexGraph = (site) => filesInGit(site, ['ls-files', '-v', '--stage', '-z'], /^H 100644 ([a-f0-9]+) 0$/);

export function blobId(bytes, parent) {
  return createHash(parent.length === 64 ? 'sha256' : 'sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
}

function verifyNoFilters(site, names) {
  const input = names.map((name) => name + '\0').join('');
  const attr = localGit(site.top, ['check-attr', '-z', '--stdin', 'filter'], input);
  if (!attr.ok) return attr;
  const fields = attr.value.split('\0');
  if (fields.length !== names.length * 3 + 1 || names.some((name, i) => fields[i * 3] !== name || fields[i * 3 + 1] !== 'filter')) {
    return err('Git did not verify the filter for every roadmap path');
  }
  const filtered = names.find((_, i) => !['unspecified', 'unset'].includes(fields[i * 3 + 2]));
  return filtered ? err('an external Git filter prevents verifying the roadmap blob for ' + filtered) : ok(null);
}

function matchesWriterBytes(bytes, oid, parent) {
  return blobId(bytes, parent) === oid || blobId(Buffer.from(bytes.toString('latin1').replace(/\r\n/g, '\n'), 'latin1'), parent) === oid;
}

/** Hash supplied bytes using only supported Git conversion, without writing an object or running an external filter. */
export function canonicalBlobId(site, name, bytes) {
  const allowed = verifyNoFilters(site, [name]);
  if (!allowed.ok) return allowed;
  const hash = localGit(site.top, ['hash-object', '--path=' + name, '--stdin'], bytes);
  if (!hash.ok) return hash;
  const oid = hash.value.trim();
  return matchesWriterBytes(bytes, oid, site.parent)
    ? ok(oid) : err('Git conversion changes roadmap bytes beyond CRLF normalization at ' + name);
}

export const sameEntries = (a, b, equal = (value, other) => value === other) =>
  a.size === b.size && [...a].every(([name, value]) => b.has(name) && equal(value, b.get(name)));

export const sameGraph = (a, b) => sameEntries(a, b, (bytes, other) => bytes.equals(other));

/** The blob IDs Git would stage for these worktree files, in order, without writing an object or running a filter. */
function stagedIds(site, names) {
  if (names.length === 0) return ok([]);
  if (names.some((name) => /[\r\n]/.test(name) || name.startsWith('"'))) return err('the primary graph has a filename that cannot be verified');
  const allowed = verifyNoFilters(site, names);
  if (!allowed.ok) return allowed;
  const hashes = localGit(site.top, ['hash-object', '--stdin-paths'], names.join('\n') + '\n');
  if (!hashes.ok) return hashes;
  const oids = hashes.value.trim().split(/\r?\n/);
  return oids.length === names.length ? ok(oids) : err('Git did not verify every primary graph file');
}

/** Apply the registration baseline: both Git's hashes and the saved bytes must match, allowing CRLF checkout. */
export function cleanGraph(site, disk, baseline) {
  if (!sameEntries(disk, baseline, (bytes, oid) => matchesWriterBytes(bytes, oid, site.parent))) return ok(false);
  const names = [...disk.keys()];
  const oids = stagedIds(site, names);
  return oids.ok ? ok(names.every((name, i) => oids.value[i] === baseline.get(name))) : oids;
}

/** The whole graph as Git would stage it: name to blob ID. Refuses a conversion that changes more than line endings. */
export function canonicalGraph(site, disk) {
  const names = [...disk.keys()];
  const oids = stagedIds(site, names);
  if (!oids.ok) return oids;
  const changed = names.find((name, i) => !matchesWriterBytes(disk.get(name), oids.value[i], site.parent));
  return changed
    ? err('Git conversion changes roadmap bytes beyond CRLF normalization at ' + changed) : ok(new Map(names.map((name, i) => [name, oids.value[i]])));
}

/** Whether local main still contains a commit. A commit Git no longer has counts as not contained. */
export function mainContains(site, commit) {
  const answer = localGit(site.top, ['merge-base', '--is-ancestor', commit, site.parent]);
  return answer.ok ? ok(true) : [1, 128].includes(answer.status) ? ok(false) : answer;
}

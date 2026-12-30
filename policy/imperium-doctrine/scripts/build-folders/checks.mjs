// What must hold before a recorded build folder may be deleted. Each check returns the reason to keep the folder, or
// null. Anything that cannot be checked is a reason to keep it.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { dataDir } from '../hooks/lib/data-dir.mjs';
import { ended, isOwn, keyOf, near, placeOf, plain, recordsDir, removed, within } from '../hooks/lib/build-record.mjs';
import { programPath, withoutGitLocation } from '../lib/helpers.mjs';
import { shownMerged } from '../retire/inspect.mjs';
import { builtElsewhere, cargoFiles, isMarker, walk } from './layout.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const MARKER = 'CACHEDIR.TAG';
const CACHE_VARIABLES = [
  'CARGO_HOME', 'RUSTUP_HOME', 'SCCACHE_DIR', 'CCACHE_DIR', 'CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET_DIR',
  'CARGO_BUILD_BUILD_DIR', 'GOCACHE',
  'GOMODCACHE', 'GRADLE_USER_HOME', 'NUGET_PACKAGES', 'npm_config_cache', 'PIP_CACHE_DIR', 'UV_CACHE_DIR', 'HF_HOME',
  'XDG_CACHE_HOME', 'VCPKG_DEFAULT_BINARY_CACHE',
];
const CACHE_NAME = /\/(?:\.cargo|\.rustup|\.?sccache|\.?ccache|\.npm|\.pnpm-store|\.gradle|\.m2|\.nuget|\.cache)(?:\/|$)/i;

const text = (file) => (fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '');

/** The output folders the Cargo configuration beside `dir` names. */
const configured = (dir, cargo = path.join(dir, '.cargo')) => ['config.toml', 'config']
  .flatMap((name) => [...text(path.join(cargo, name)).matchAll(/\b(?:target|build)-dir["']?\s*=\s*["']([^"'\n]+)["']/g)])
  .map((m) => keyOf(path.resolve(dir, m[1])));
const upwards = (dir) => (path.dirname(dir) === dir ? [dir] : [dir, ...upwards(path.dirname(dir))]);

/** A build root permits deletion, so its line holds paths and nothing else; more on a shared cache line only protects more. */
const LABEL = {
  'shared cache': /^\s*(?:(?:[-*+]|\d+[.)])\s+)?shared cache:\s*`/i,
  'build root': /^\s*(?:(?:[-*+]|\d+[.)])\s+)?build root:\s*`[^`]+`(?:\s*,\s*`[^`]+`)*\s*$/i,
};

/** The `Shared cache:` and `Build root:` lines of storage.md. `stop`: why nothing may be deleted on this reading. */
export function readStorage(file = path.join(ROOT, 'local-paths', 'storage.md')) {
  const lists = { 'shared cache': [], 'build root': [] };
  if (!fs.existsSync(file)) return { lists, state: `not read: ${file} does not exist`, stop: `${file} does not exist, so neither the build root nor the shared caches are known; give --storage <file>` };
  const unread = [];
  for (const line of text(file).split(/\r?\n/).filter((l) => /shared cache|build root/i.test(l))) {
    const label = Object.keys(LABEL).find((name) => LABEL[name].test(line));
    const paths = [...line.matchAll(/`([^`]+)`/g)].map((p) => p[1]);
    if (label && paths.length && paths.every((p) => path.isAbsolute(p))) lists[label].push(...paths);
    else unread.push(line.trim());
  }
  const meant = unread.find((l) => /(?:shared cache|build root)s?\W*:/i.test(l));
  const state = `read: ${lists['shared cache'].length} shared caches, ${lists['build root'].length} build roots${unread.map((l) => `; not understood: ${l}`).join('')}`;
  return { lists, state, stop: meant && `${file} has a line that cannot be read as a label and absolute paths in backticks, for a build root with nothing else on the line: ${meant}` };
}

/** What storage.md and the environment say: folders several checkouts use, and the build root. */
export function sharedFolders(env, lists) {
  const cargoHome = path.resolve(env.CARGO_HOME || path.join(os.homedir(), '.cargo'));
  const keys = (list) => list.filter((p) => p && path.isAbsolute(p)).map(keyOf);
  return { caches: [...keys([...CACHE_VARIABLES.map((name) => env[name]), ...lists['shared cache']]), ...configured(path.dirname(cargoHome), cargoHome)], buildRoots: keys(lists['build root']) };
}

/**
 * One work tree may use the folder. Another one is seen when a command there named the folder, one inside it or one
 * around it, when a command there named a folder that could not be read, or when its Cargo configuration names it.
 */
export function sharedWith(rec, records, ctx) {
  const owner = (r) => r.worktree ?? r.session;
  const other = records.find((r) => !r.unknown && owner(r) !== owner(rec) && near(r.key, rec.key));
  if (other) return `also named by another worktree or session (${other.worktree ?? 'worktree not known'})`;
  if (rec.branches) return 'its worktree used it on more than one branch, or changed the branch in a command that used it';
  if (rec.unclear) return 'Git does not show from which commits a command built into it';
  // The folder did not exist before its record, so only a later command can mean it.
  const unknown = records.find((r) => r.unknown && !ended(r) && (!r.worktree || r.worktree !== rec.worktree) && r.at >= rec.at);
  if (unknown) return `${unknown.worktree ?? 'a work tree that is not known'} built into a folder that could not be read from its command, maybe this one (${unknown.file})`;
  const trees = new Set(otherTrees(rec, records, ctx).flatMap(upwards));
  if (rec.worktree) upwards(path.dirname(rec.worktree)).forEach((p) => trees.add(p));
  const by = [...trees].find((p) => configured(p).some((key) => near(key, rec.key)));
  return by ? `the Cargo configuration in ${by} names it` : null;
}

/** The other work trees that are there: of this repository, and every one a record names. */
function otherTrees(rec, records, ctx) {
  const known = [...ctx.worktrees.map((w) => w.path), ...records.map(placeOf)].filter((p) => p && fs.existsSync(p));
  const own = rec.worktree && keyOf(rec.worktree);
  return [...new Map(known.map((p) => [keyOf(p), p])).values()].filter((p) => keyOf(p) !== own);
}

const SETTINGS_BYTES = 1024 * 1024;
/** Files Git ignores, such as `.env` or `.vscode/settings.json`: at the top of an ignored place, not inside output folders. */
function ignoredFiles(tree, listed) {
  return listed.split('\0').filter(Boolean).flatMap((name) => {
    const at = path.join(tree, name);
    if (!name.endsWith('/')) return [at];
    if (!path.basename(at).startsWith('.')) return [];
    return fs.readdirSync(at, { withFileTypes: true }).filter((e) => e.isFile()).map((e) => path.join(at, e.name));
  }).filter((file) => fs.lstatSync(file).isFile() && fs.statSync(file).size <= SETTINGS_BYTES);
}

/** A script or setting in another work tree that names the folder by its path below the build root. */
function namedInFiles(rec, records, ctx) {
  const root = rootOf(rec, ctx);
  const parts = keyOf(rec.dir).slice(root.length).split('/').filter(Boolean).map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  // Read by git as POSIX and by JavaScript: only a doubled backslash means one in both.
  const pattern = `[\\\\/"'\`]${parts.join('[\\\\/]+')}([^A-Za-z0-9_.-]|$)`;
  for (const tree of otherTrees(rec, records, ctx)) {
    const git = (...args) => spawnSync(programPath('git'), args, { cwd: tree, env: withoutGitLocation(), encoding: 'utf8', timeout: 120000, windowsHide: true, maxBuffer: 64 * 1024 * 1024 });
    const found = git('grep', '--untracked', '-I', '-l', '-i', '-E', '-e', pattern);
    if (found.status === 0) return `a file in another worktree names it (${path.join(tree, found.stdout.split('\n')[0])})`;
    const ignored = found.status === 1 ? git('ls-files', '-z', '--others', '--ignored', '--exclude-standard', '--directory') : found;
    if (ignored.status !== 0) return `the files of another worktree could not be searched (${tree})`;
    const file = ignoredFiles(tree, ignored.stdout).find((f) => new RegExp(pattern, 'i').test(fs.readFileSync(f, 'utf8')));
    if (file) return `a file in another worktree names it (${file})`;
  }
  return null;
}

/**
 * The configured build root that holds the folder. A root that is a whole drive, or holds the home folder or a worktree, sets nothing apart.
 */
function rootOf(rec, ctx) {
  return ctx.shared.buildRoots.find((r) => rec.key !== r && within(rec.key, r) && !tooWide(r, ctx));
}
const tooWide = (root, ctx) => path.dirname(root) === root || root === keyOf(path.parse(root).root)
  || [os.homedir(), ...ctx.worktrees.map((w) => w.path)].some((p) => within(keyOf(p), root));

function placeReason(rec, ctx) {
  const { key } = rec;
  if (fs.lstatSync(rec.dir).isSymbolicLink()) return 'the folder is itself a link';
  if (!fs.lstatSync(rec.dir).isDirectory()) return 'not a folder';
  if (keyOf(rec.dir) !== key) return 'the path now leads to another folder than the recorded one';
  if (path.parse(rec.dir).root === rec.dir || keyOf(path.parse(rec.dir).root) === key) return 'a drive root';
  if (key.includes('/.git/')) return 'inside a Git folder';
  for (const [p, what] of [[os.homedir(), 'the home folder'], [dataDir(ctx.env), 'the Doctrine data folder'], [recordsDir(ctx.env), 'the Doctrine data folder'], [ROOT, 'Doctrine itself'], [process.cwd(), 'the current folder']]) {
    if (within(keyOf(p), key)) return `it is or holds ${what}`;
  }
  if (CACHE_NAME.test(key) || ctx.shared.caches.some((s) => within(key, s) || within(s, key))) return 'a shared cache';
  if (ctx.worktrees.some((w) => within(keyOf(w.path), key))) return 'it holds a worktree';
  const { buildRoots } = ctx.shared;
  if (!buildRoots.length) return 'no build root is configured in local-paths/storage.md';
  if (buildRoots.some((r) => within(r, key))) return 'it is or holds the build root';
  if (!buildRoots.some((r) => within(key, r))) return 'outside the build root that local-paths/storage.md names';
  if (!rootOf(rec, ctx)) return 'the build root that local-paths/storage.md names is a drive, or holds a worktree or the home folder';
  const tree = upwards(path.dirname(rec.dir)).find((p) => fs.existsSync(path.join(p, '.git')));
  return tree ? `inside another work tree (${tree}), whose own builds may use it` : null;
}

/** File times lag behind the clock by up to one tick of the system. */
const TICK_MS = 20;
/** True when a recorded command ran at `time`. What is older than the folder was copied with its time and shows nothing. */
const recorded = (rec, time) => time < rec.at - TICK_MS || (rec.runs ?? []).some((r) => time >= r.from - TICK_MS && time <= r.to + TICK_MS);

/** The folder in the walk `tree` that is a Git repository, or undefined. */
function repositoryIn(tree) {
  const names = new Map();
  for (const { rel } of tree) {
    const at = path.posix.dirname(rel);
    names.set(at, (names.get(at) ?? new Set()).add(path.posix.basename(rel).toLowerCase()));
  }
  return [...names].find(([, has]) => has.has('.git') || (has.has('head') && has.has('objects') && has.has('refs')))?.[0];
}

/**
 * What lies in the folder: { bytes, depInfo, stray, tree } or { reason }. `stray`: a file written while no recorded
 * command ran. Every file must be one that Cargo writes. `tree` is read before anything is judged, so that the same
 * walk after the rename shows every change since.
 */
export function scan(rec) {
  let bytes = 0;
  let stray = null;
  const depInfo = [];
  try {
    const tree = walk(rec.dir);
    // A deletion takes the marker last, so what an earlier run left either has it or is empty.
    if (!isMarker(path.join(rec.dir, MARKER)) && !(rec.partial && !tree.length)) return { reason: 'it has no marker (CACHEDIR.TAG) that shows Cargo made it' };
    const repository = repositoryIn(tree);
    if (repository) return { reason: `it holds a Git repository (${path.join(rec.dir, repository)})` };
    const cargoFile = cargoFiles(rec.dir, rec.partial);
    for (const e of tree.filter((x) => !x.folder)) {
      const p = path.join(rec.dir, e.rel);
      if (e.link !== null) {
        if (!within(keyOf(path.resolve(path.dirname(p), e.link)), rec.key)) return { reason: `a link leads out of it (${p})` };
        continue;
      }
      const kind = cargoFile(e.rel);
      if (!kind) return { reason: `it holds something Cargo does not write (${p})` };
      if (kind === 'dep-info') depInfo.push(p);
      if (kind !== 'copied' && !recorded(rec, e.mtimeMs)) stray ??= p;
      bytes += e.size;
    }
    return { bytes, depInfo, stray, tree };
  } catch (e) {
    return { reason: `it could not be read completely (${e.code ?? e.message})` };
  }
}

/** The commits of a merged pull request of the branch into the base, or null: with this head, or, when the branch is gone, holding every commit the last build may have read. */
function mergedPull(rec, ctx, head) {
  const r = ctx.run('gh', ['pr', 'list', '--state', 'merged', '--head', rec.branch, '--base', ctx.base, '--json', `headRefOid,isCrossRepository${head ? '' : ',commits'}`], { cwd: ctx.repo });
  if (!r.ok) return null;
  const inBase = (oid) => ctx.run('git', ['merge-base', '--is-ancestor', oid, ctx.integration], { cwd: ctx.repo }).ok; // where a new branch began
  try {
    const pull = JSON.parse(r.out).find((p) => !p.isCrossRepository && (head ? p.headRefOid === head : Boolean(rec.head) && [rec.head, ...(rec.heads ?? [])].every((oid) => p.commits.some((c) => c.oid === oid) || (oid !== rec.head && inBase(oid)))));
    return pull ? (pull.commits ?? []).map((c) => c.oid) : null;
  } catch { return null; }
}

/**
 * Why a commit the folder may be built from is not merged with its branch, or null: another branch, here or on a remote
 * (there also one of the same name), or a worktree without a branch holds it and is not merged. `own`: commits that are
 * merged with the branch, as is all before `head`. A commit that nothing holds any more was taken back.
 */
function elsewhereReason(rec, ctx, head, own) {
  const failed = 'Git could not say which branches hold the commits it was built from';
  const outside = (tips, ...merged) => ctx.run('git', ['rev-list', ...tips, '--not', ctx.integration, ...merged], { cwd: ctx.repo });
  const stood = [...new Set([rec.head, ...(rec.stood ?? rec.heads ?? [])])].filter((oid) => oid && !own.includes(oid));
  if (!stood.length) return null;
  const left = outside(stood, ...(head ? [head] : []));
  if (!left.ok) return failed;
  const listed = new Set(left.out.split(/\s+/));
  const oids = stood.filter((oid) => listed.has(oid));
  if (!oids.length) return null;
  const refs = ctx.run('git', ['for-each-ref', '--format=%(refname:short)', '--no-merged', ctx.integration, ...oids.flatMap((oid) => ['--contains', oid]), 'refs/heads', 'refs/remotes'], { cwd: ctx.repo });
  if (!refs.ok) return failed;
  let holder = refs.out.split(/\r?\n/)[0];
  for (const w of holder ? [] : ctx.worktrees.filter((x) => !x.branch && x.head)) {
    const held = outside([w.head]);
    if (!held.ok) return failed;
    if (held.out.split(/\s+/).some((oid) => oids.includes(oid))) holder = `the worktree ${w.path}`;
  }
  return holder ? `built from a commit of ${holder}, which is not merged` : null;
}

/** The branch must be merged now, and a worktree that still exists must be the one being retired, clean and unlocked. */
function mergeReason(rec, ctx) {
  if (!rec.worktree || !rec.branch) return 'its worktree or branch is not known';
  if (keyOf(rec.repo) !== ctx.repoKey) return 'its worktree belongs to another repository than --checkout';
  if (!rec.admin) return 'made from the main checkout, which is not retired';
  if (!ctx.fresh) return 'the remote could not be asked now';
  const live = ctx.worktrees.find((w) => keyOf(w.path) === keyOf(rec.worktree));
  let head = null;
  if (live) {
    if (!ctx.retiring.has(keyOf(live.path))) return 'its worktree is still there and is not being retired';
    if (live.primary || live.locked) return 'its worktree is locked or the main checkout';
    if (live.branch !== rec.branch) return `its worktree is now on another branch than ${rec.branch}`;
    const st = ctx.run('git', ['status', '--porcelain', '--untracked-files=all'], { cwd: live.path });
    if (!st.ok || st.out) return 'its worktree holds uncommitted work';
    head = live.head;
  } else {
    if (!removed(rec)) return 'Git does not show that its worktree was removed: the folder is still there, was moved, or its drive is away';
    if (ctx.worktrees.some((w) => w.branch === rec.branch)) return 'its branch is checked out in another worktree';
    const tip = ctx.run('git', ['rev-parse', '--verify', '--quiet', `refs/heads/${rec.branch}`], { cwd: ctx.repo });
    if (tip.ok) head = tip.out;
  }
  const byMerge = head && shownMerged(ctx.run, { head, branch: rec.branch }, { repo: ctx.repo, integration: ctx.integration, useGh: false });
  const pulled = byMerge ? [] : mergedPull(rec, ctx, head);
  if (pulled) return elsewhereReason(rec, ctx, head, pulled);
  if (!head) return `${rec.branch} is gone, and no merged pull request into ${ctx.base} holds the commit it was built from`;
  return `${rec.branch} is not shown as merged into ${ctx.integration}`;
}

const names = (t, key) => plain(t).includes(key);

/** Command lines, and where the system tells it the open files and current folders, of the other processes. */
export function processText(run) {
  if (process.platform === 'win32') {
    const script = `Get-CimInstance Win32_Process | Where-Object ProcessId -ne ${process.pid} | ForEach-Object { "$($_.ExecutablePath) $($_.CommandLine)" }`;
    return run('powershell', ['-NoProfile', '-NonInteractive', '-Command', script]);
  }
  const lines = run('ps', ['-axww', '-o', 'command=']);
  if (!lines.ok || process.platform !== 'linux') {
    const open = lines.ok ? run('lsof', ['-nPw', '-F', 'n']) : lines;
    return { ok: open.ok, out: `${lines.out}\n${open.out}` };
  }
  const links = [];
  const read = (p) => { try { links.push(fs.readlinkSync(p)); } catch { /* ended, or another user's */ } };
  for (const pid of fs.readdirSync('/proc').filter((n) => /^\d+$/.test(n) && Number(n) !== process.pid)) {
    read(`/proc/${pid}/cwd`);
    read(`/proc/${pid}/exe`);
    let fds = [];
    try { fds = fs.readdirSync(`/proc/${pid}/fd`); } catch { /* as above */ }
    fds.forEach((fd) => read(`/proc/${pid}/fd/${fd}`));
  }
  return { ok: true, out: `${lines.out}\n${links.join('\n')}` };
}

/** The text of every lease, holder and waiter file under the hardware lock's folder; none without Hardware Lock. */
export function leaseText(root) {
  if (!fs.existsSync(root)) return { ok: true, files: [] };
  try {
    const files = fs.readdirSync(root, { recursive: true, withFileTypes: true }).filter((e) => e.isFile() && e.name.endsWith('.json'));
    return { ok: true, files: files.map((e) => {
      try {
        return fs.readFileSync(path.join(e.parentPath, e.name), 'utf8');
      } catch (error) {
        if (error.code === 'ENOENT') return ''; // released while reading
        throw error;
      }
    }) };
  } catch (e) {
    return { ok: false, error: e.message };
  }
}

/** Hardware Lock keeps only the start of a command, so a text that ends inside the path counts, and so does the holder. */
function leaseReason(rec, file) {
  if (names(file, rec.key)) return 'a hardware lease names it';
  let lease;
  try { lease = JSON.parse(file); } catch { return null; }
  const users = (rec.users ?? []).map((u) => u.split('/'));
  if (users.some(([session, agent]) => session && lease?.sessionId === session && (lease.shared || (lease.agentId ?? '') === agent))) return 'a session that built into it holds or waits for a hardware lease';
  const end = plain(String(lease?.reason ?? ''));
  for (let n = rec.key.length - 1; n > 3; n -= 1) if (end.endsWith(rec.key.slice(0, n))) return 'a hardware lease whose text is cut short may name it';
  return null;
}

/** A lease or a running process that uses the folder; the name it is moved to starts with its own, so this finds both. */
export function useReason(rec, ctx) {
  const leases = ctx.leases();
  if (!leases.ok) return 'the hardware leases could not be read';
  const leased = leases.files.map((f) => leaseReason(rec, f)).find(Boolean);
  if (leased) return leased;
  const processes = ctx.processes();
  if (!processes.ok || !processes.out.trim()) return 'the running processes could not be listed';
  return names(processes.out, rec.key) ? 'a running process uses it' : null;
}

/** { reason } to keep the folder, or { bytes, tree } when every condition holds. */
export function judge(rec, records, ctx) {
  if (!rec.created) return { reason: 'it existed before this worktree named it' };
  const place = placeReason(rec, ctx);
  if (place) return { reason: place };
  if (!isOwn(rec)) return { reason: 'not known to be the folder the recorded command made' };
  const reason = sharedWith(rec.partial ? { ...rec, key: rec.was } : rec, records, ctx) ?? mergeReason(rec, ctx);
  if (reason) return { reason };
  if ((rec.runs ?? []).some((r) => !r.to)) return { reason: 'a recorded command that used it has no known end: it runs, went to the background or was stopped' };
  const content = scan(rec);
  if (content.reason) return content;
  const used = (rec.partial ? null : builtElsewhere(rec, content.depInfo, ctx) ?? namedInFiles(rec, records, ctx)) ?? useReason(rec, ctx);
  if (used) return { reason: used };
  return content.stray ? { reason: `it was used while no recorded command ran (${content.stray} was written then)` } : content;
}

// Which agent made which build folder. Before a command that names a folder runs, a record says whether the folder was
// already there (`created`); after the command ran, the record gets the identity of the folder it made (`id`).
// scripts/build-folders.mjs deletes only the folder with that identity, so everything this file cannot read plainly
// ends as "not known" and is kept. `runs` says when the recorded commands ran, so that a file written at any other time
// shows a use nobody recorded.
import fs from 'node:fs';
import path from 'node:path';
import { realPath } from '../../lib/real-path.mjs';
import { VARIABLE, callOf, listName, openFile, plain, recordedFolders, recordsDir, within } from './build-note.mjs';
import { parseCommands } from './shell-parse.mjs';

export { plain, recordsDir, within };

const WINDOWS = process.platform === 'win32';
const MOVES = new Set(['cd', 'chdir', 'pushd', 'push-location', 'set-location', 'sl']);
/** Text that may name a build folder. Where it stands in a form this file cannot read, the folder counts as unknown. */
const MENTION = /CARGO_(?:BUILD_)?(?:TARGET|BUILD)_DIR|(?:--|build\.|["'\s]|^)target-dir|build\.build-dir|\bcmake\b[\s\S]*(?:-B|--build|--preset)/i;
/** Reading the variable names no folder; `${NAME:=x}` and `$env:NAME = x` do. */
const READS_VARIABLE = /\$(?:env:)?CARGO_(?:BUILD_)?(?:TARGET|BUILD)_DIR\b(?!\s*\+?=)|\$\{(?:env:)?CARGO_(?:BUILD_)?(?:TARGET|BUILD)_DIR\}(?!\s*\+?=)/gi;
/** Words in front of a command that change neither the command nor its folder. */
const PREFIX = /^(?:do|then|else|elif|if|while|until|!|\{|time|nohup|command|exec|timeout|nice|-n|\d+[smhd]?)$/;
/** Programs that only print, search or remove what they are given, unless the same command line also runs text. */
const READERS = new Set(['[', '[[', 'cat', 'dir', 'du', 'echo', 'egrep', 'fgrep', 'gc', 'gci', 'get-childitem', 'get-content', 'get-item', 'gh', 'grep', 'head', 'less', 'ls', 'mkdir', 'printf', 'remove-item', 'rg', 'ri', 'rm', 'sed', 'select-string', 'sls', 'stat', 'tail', 'tee', 'test', 'test-path', 'unset', 'write-host', 'write-output']);
const GIT_READERS = new Set(['add', 'blame', 'commit', 'diff', 'grep', 'log', 'notes', 'show', 'stash', 'status', 'tag']);
const RUNNERS = new Set(['bash', 'cmd', 'dash', 'eval', 'fish', 'iex', 'invoke-expression', 'node', 'parallel', 'perl', 'powershell', 'pwsh', 'python', 'python3', 'ruby', 'sh', 'source', 'xargs', 'zsh']);
const base = (word) => word.replace(/^.*[\\/]/, '').replace(/\.exe$/i, '').toLowerCase();

/** One spelling per folder, for comparing: forward slashes, and one letter case where the system ignores case. */
export const keyOf = (p) => spelled(realPath(p));
function spelled(real) {
  const full = real.replace(/\\/g, '/').replace(/(.)\/+$/, '$1');
  return process.platform === 'linux' ? full : full.toLowerCase();
}

/** keyOf for the words of one command, which lie in few folders: a hook asks once for each folder. */
function keysOnce() {
  const known = new Map();
  const real = (p) => {
    if (known.has(p)) return known.get(p);
    let is;
    try { is = fs.realpathSync.native(p); } catch {
      const parent = path.dirname(p);
      is = parent === p ? p : path.join(real(parent), path.basename(p));
    }
    known.set(p, is);
    return is;
  };
  return (p) => spelled(real(path.resolve(p)));
}

/** The commit of a branch from the ref files, or null. */
function headOf(common, branch) {
  const loose = path.join(common, 'refs', 'heads', branch);
  if (fs.existsSync(loose)) return fs.readFileSync(loose, 'utf8').trim();
  const packed = path.join(common, 'packed-refs');
  const lines = fs.existsSync(packed) ? fs.readFileSync(packed, 'utf8').split(/\r?\n/) : [];
  return lines.find((l) => l.endsWith(` refs/heads/${branch}`))?.split(' ')[0] ?? null;
}

/**
 * The work tree holding `dir`, read from its files without starting git: { root, branch, head, repo, admin, git }, or null.
 * `admin` is the folder Git keeps for a linked work tree, null for the main checkout; it stays when the tree is moved.
 */
export function treeOf(dir) {
  for (let at = path.resolve(dir); ; at = path.dirname(at)) {
    const dot = path.join(at, '.git');
    const st = fs.lstatSync(dot, { throwIfNoEntry: false });
    if (st) {
      const linked = st.isFile();
      const git = linked ? path.resolve(at, fs.readFileSync(dot, 'utf8').replace(/^gitdir:\s*/, '').trim()) : dot;
      const branch = /^ref: refs\/heads\/(.+)$/m.exec(fs.readFileSync(path.join(git, 'HEAD'), 'utf8'))?.[1].trim() ?? null;
      const common = path.join(git, 'commondir');
      const repo = fs.existsSync(common) ? path.resolve(git, fs.readFileSync(common, 'utf8').trim()) : git;
      return { root: realPath(at), branch, head: branch && headOf(repo, branch), repo: realPath(repo), admin: linked ? realPath(git) : null, git };
    }
    if (path.dirname(at) === at) return null;
  }
}

const logOf = (git) => path.join(git, 'logs', 'HEAD');
/** Where a work tree stands before a command: Git writes the file HEAD anew for every branch change, and a line into its log for every move. */
function standing({ git, branch, head }) {
  const st = fs.statSync(path.join(git, 'HEAD'), { bigint: true });
  return { branch, head, mark: `${st.ino}:${st.mtimeNs}`, log: fs.statSync(logOf(git), { throwIfNoEntry: false })?.size ?? null };
}

/**
 * What a command did to its work tree since `start`: { branches: true } when it changed the branch, also when it went
 * back; { unclear: true } when Git's log does not lead from the commit before to the one now; else { head, heads }, with
 * every commit the branch stood on meanwhile, as the build may have read any of them.
 */
function movesSince(start, tree) {
  if (!start || !tree?.head) return { unclear: true };
  const now = standing(tree);
  if (now.branch !== start.branch || now.mark !== start.mark) return { branches: true };
  if (start.log === null || now.log === null || now.log < start.log) return { unclear: true };
  const lines = now.log > start.log ? fs.readFileSync(logOf(tree.git)).subarray(start.log).toString('utf8').split('\n').slice(0, -1) : [];
  const heads = [start.head];
  for (const line of lines) {
    const [, from, to] = /^([0-9a-f]{40,64}) ([0-9a-f]{40,64}) /.exec(line) ?? [];
    if (!to || from !== heads.at(-1)) return { unclear: true };
    heads.push(to);
  }
  return heads.at(-1) === tree.head ? { head: tree.head, heads } : { unclear: true };
}

/** True when one of two keys is the other or lies inside it. */
export const near = (a, b) => within(a, b) || within(b, a);

/** True when the text names the recorded folder or something in it. */
const mentions = (text, folder) => folder.spellings.some((key) => {
  for (let i = text.indexOf(key); i >= 0; i = text.indexOf(key, i + 1)) if (!/[\w.-]/.test(text[i + key.length] ?? ' ')) return true;
  return false;
});

/** True when a path in a command is the folder or lies in it. A path that cannot be read counts when the folder's name is a part of it. */
const touches = (p, folder) => (p.key ? within(p.key, folder.key) : p.parts.length > 1 && folder.names.some((n) => p.parts.includes(n)));

const expand = (word, variables, bash) => word.replace(/\$(?:\{(\w+)\}|(\w+))/g, (all, a, b) => variables.get(bash ? a ?? b : (a ?? b).toLowerCase()) ?? all);

/** A path as the shell meant it, absolute, or null when it cannot be told without running the command. */
function resolveWord(word, cwd, variables, bash) {
  if (!word || (!bash && /\$\w+[.:[]/.test(word))) return null; // PowerShell: a property or another scope
  let p = expand(word, variables, bash);
  if (/[$`*?%<>|{}\u0000]|^~/.test(p)) return null;
  if (WINDOWS && bash) {
    p = p.replace(/^\/([a-z])(?=\/|$)/i, '$1:');
    if (p.startsWith('/')) return null; // a Git Bash mount such as /tmp
  }
  if (path.isAbsolute(p)) return path.normalize(p);
  return cwd ? path.resolve(cwd, p) : null;
}

const only = (words, tool) => READERS.has(tool)
  || (tool === 'git' && GIT_READERS.has(words.slice(1).find((w, i, all) => !w.startsWith('-') && !/^-[Cc]$/.test(all[i - 1] ?? ''))))
  || (words.length === 1 && /^\$(?:env:)?\w+$/i.test(words[0]));

/** Take the assignments off the front of `words`; returns the values given to a build folder variable. */
function takeAssignments(words, variables, bash) {
  const given = [];
  for (;;) {
    const word = bash ? words[0] ?? '' : (words[0] ?? '').replace(/^\$\{((?:env:)?\w+)\}/i, '$$$1');
    const m = (bash ? /^()(\w+)(?:(\+?)=([\s\S]*))?$/ : /^\$(env:)?(\w+)(?:(\+?)=([\s\S]*))?$/i).exec(word);
    const spaced = !bash && m && m[4] === undefined && /^\+?=$/.test(words[1] ?? '');
    if (!m || (m[4] === undefined && !spaced)) return given;
    const rest = words.slice(spaced ? 3 : 1);
    let value = spaced ? words[2] : m[4];
    // In PowerShell, words without quotes are a command, and what stands in parentheses was read as another command.
    const known = !(m[3] || words[1] === '+=') && value !== undefined && (bash || (!rest.length && path.isAbsolute(expand(value, variables, bash))));
    const none = bash ? value === '' : /^\$null$/i.test(value ?? '') || (spaced && value === '');
    if (known) value = expand(value, variables, bash);
    if (!m[1]) {
      const name = bash ? m[2] : m[2].toLowerCase();
      if (known) variables.set(name, value); else variables.delete(name);
    }
    if (VARIABLE.test(m[2]) && !none) given.push(known ? value : null);
    words.splice(0, words.length, ...(!bash && rest.length && spaced ? words.slice(2) : rest));
  }
}

/** The folder a CMake or make call works on: { named } makes it, { used } builds what is there; null is unreadable. */
function generated(words, tool, at) {
  const k = words.findIndex((w) => base(w) === 'cmake');
  const args = words.slice(k < 0 ? 1 : k + 1);
  const value = (name) => {
    const i = args.findIndex((w) => w === name || w.startsWith(`${name}=`) || (name.length === 2 && w.startsWith(name)));
    return i < 0 ? undefined : args[i] === name ? args[i + 1] ?? null : args[i].slice(name.length).replace(/^=/, '');
  };
  if (k < 0) return ['make', 'gmake', 'ninja', 'ctest'].includes(tool) ? { used: value(tool === 'ctest' ? '--test-dir' : '-C') ?? '.' } : {};
  if (args.some((w) => w.startsWith('--preset'))) return { named: null };
  const source = value('-S') ?? args.find((w, i) => !w.startsWith('-') && !/^-[BSGDATCU]$/.test(args[i - 1] ?? ''));
  if (value('-B') !== undefined) return { named: value('-B'), source };
  if (value('--build') !== undefined) return { used: value('--build') };
  const other = args.some((w) => /^(?:-[PEN]|--(?:install|open|workflow|find-package|help.*|version))$/.test(w));
  return k === 0 && source && !other ? { named: '.', source } : {};
}

/**
 * What a command line does with build folders: { found, at, quiet, paths }. `found` lists [{ dir, source, used }]: the folder,
 * the folder whose sources the build reads, and whether it only builds what is there. `dir` is null when only running
 * the command would tell it; every form this function does not know ends there. `quiet`: it only prints or searches.
 * `paths`: where each other command runs, and each of its words read as a path: [{ word, dir, source }].
 */
export function readCommand(command, { cwd, shell = 'bash' } = {}) {
  const bash = shell !== 'powershell';
  const variables = new Map();
  const found = [];
  const add = (dir, source, used) => found.push({ dir, source, ...(used && { used }) });
  let at = cwd;
  let quiet = true;
  const paths = [];
  const visited = [cwd];
  // A folder change inside a subshell, or a change back, is not followed: the source is then not known.
  const unclear = /[({]\s*(?:cd|chdir|pushd|push-location|set-location|sl)\b|\b(?:popd|pop-location)\b/i.test(command);
  const commands = parseCommands(command, { shell }).map((c) => ({ ...c, words: [...c.words] }));
  for (const c of commands) while (PREFIX.test(c.words[0] ?? '')) { c.words.shift(); c.prefixed = true; }
  const runs = commands.some(({ words }) => words[0] === '.' || /\.(?:sh|ps1|cmd|bat|mjs|js|py)$/i.test(words[0] ?? '') || words.some((w) => RUNNERS.has(base(w))));
  for (const { words, stdin, prefixed } of commands) {
    const lead = words[0];
    if (/^(?:export|env)$/.test(lead)) words.shift();
    const assigned = takeAssignments(words, variables, bash);
    for (const w of words) if (w.includes('=') || /^(?:for|foreach|read|declare|typeset|local|readonly|unset)$/.test(words[0])) variables.delete(/^\w*/.exec(w)[0]);
    const tool = base(words[0] ?? '');
    if (MOVES.has(tool)) {
      const target = words.slice(1).find((w) => !w.startsWith('-') && w !== '/d');
      at = target && !prefixed ? resolveWord(target, at, variables, bash) : null;
      visited.push(at);
      continue;
    }
    const here = unclear ? null : at;
    for (const value of assigned) add(value === null ? null : resolveWord(value, here, variables, bash), here);
    if (!words.length || (!runs && only(words, tool))) continue;
    quiet = false;
    if (at) paths.push({ word: '.', dir: at, source: here });
    for (const word of new Set(words.flatMap((w) => [w, w.slice(w.indexOf('=') + 1)]))) paths.push({ word, dir: resolveWord(word, here, variables, bash), source: here });

    const cargo = tool === 'cargo' || tool === 'cross';
    const after = (...names) => { const i = words.findIndex((w) => names.includes(w)); return i < 0 ? undefined : words[i + 1] ?? ''; };
    const { named, used, source: tree } = generated(words, tool, at);
    const from = cargo ? after('--manifest-path', '-C') : tool === 'cmake' ? tree : undefined;
    const moved = !cargo && !used && words.some((w) => /^(?:-C|-D|--chdir|--cwd|--prefix)(?:=|$)/.test(w));
    const source = moved ? null : from === undefined || here === null ? here : resolveWord(from, here, variables, bash);
    // Another program may run the build in another folder, so there only an absolute path can be read.
    const start = (cargo && !words.includes('-C')) || tool === 'cmake' ? here : null;
    if (named !== undefined) add(resolveWord(named ?? '', start, variables, bash), source);
    if (used !== undefined) {
      const cmake = words.some((w) => base(w) === 'cmake');
      const starts = cmake && tool !== 'cmake' ? [null] : unclear ? visited : [at];
      for (const p of new Set(starts.map((v) => resolveWord(used ?? '', v, variables, bash)))) if (p || cmake) add(p, here, true);
    }
    let unread = stdin.some((s) => MENTION.test(s.text));
    for (let i = 0; i < words.length; i += 1) {
      const m = /^(?:--target-dir|(CARGO_\w+_DIR))(?:=([\s\S]*))?$/i.exec(words[i]);
      if (m && (!m[1] || VARIABLE.test(m[1]))) {
        if (m[1] && m[2] === undefined) { // the bare name: `export NAME`, `env -u NAME`
          if (lead !== 'export' && words[i - 1] !== '-u') unread = true;
        } else if (!m[1] || m[2]) add(resolveWord(m[2] ?? words[i += 1] ?? '', start, variables, bash), source);
      } else if (MENTION.test(words[i].replace(READS_VARIABLE, /^\+?=$/.test(words[i + 1] ?? '') ? '$&' : ''))) unread = true;
    }
    if (unread) add(null, here);
  }
  return { found, at: unclear ? null : at, quiet, paths };
}

const statOf = (dir) => fs.lstatSync(dir, { throwIfNoEntry: false, bigint: true });
/** What tells one folder from a later one of the same name; a rename keeps it. */
const identity = (st) => `${st.ino}:${st.birthtimeNs}`;

/** True when the folder at `dir` is the very one the recorded command made. */
export function isOwn(rec, dir = rec.dir) {
  const st = statOf(dir);
  return Boolean(rec.created && rec.id && st) && rec.id === identity(st);
}

/** 53 bits of cyrb53. Loading node:crypto for one file name costs each hook 6 ms, and nobody attacks these names. */
function hash(text, seed) {
  let [a, b] = [0xdeadbeef ^ seed, 0x41c6ce57 ^ seed];
  for (let i = 0; i < text.length; i += 1) {
    a = Math.imul(a ^ text.charCodeAt(i), 2654435761);
    b = Math.imul(b ^ text.charCodeAt(i), 1597334677);
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909);
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909);
  return (4294967296 * (2097151 & b) + (a >>> 0)).toString(16).padStart(14, '0');
}
const fileFor = (env, ...owner) => path.join(recordsDir(env), `${[1, 2].map((seed) => hash(owner.join('\n'), seed)).join('')}.json`);
/** `aside` says where a deletion moved the folder, and `deleting` that every check after the move was passed. It holds only while that folder is there: a refused or undone move leaves none. */
const settled = (rec) => (rec?.aside && !statOf(rec.aside) ? { ...rec, aside: undefined, deleting: undefined } : rec);
const load = (file) => (fs.existsSync(file) ? settled(JSON.parse(fs.readFileSync(file, 'utf8'))) : null);

/** Write a record whole or not at all: a process that ends half way leaves no unreadable record. `known`: only its folder's old record changes. */
export function saveRecord({ file, ...rec }, known = false) {
  const part = `${file}.${process.pid}.tmp`;
  if (!known) {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    listName(file, rec);
  }
  fs.writeFileSync(part, JSON.stringify(rec));
  fs.renameSync(part, file);
  return { ...rec, file };
}

/**
 * Write down that `source`'s work tree is about to be built into `dir`: one record per folder and work tree (or session,
 * when the work tree is not known). Output inside its own work tree goes with that tree and needs none. Returns the
 * record, or null.
 */
export function record({ dir, source, session, agent, call, tree = source ? treeOf(source) : null }, env = process.env, now = Date.now()) {
  const key = keyOf(dir);
  if (tree && within(key, keyOf(tree.root))) return null;
  const file = fileFor(env, key, tree?.root ?? session);
  const old = load(file);
  if (old?.aside) return { ...old, file }; // its deletion is not finished
  const there = statOf(dir) !== undefined;
  const latest = { last: now, branch: tree?.branch ?? null, users: [...new Set([...(old?.users ?? []), `${session ?? ''}/${agent ?? ''}`])] };
  // `to` is missing until the command ended, and only then its commits count: a refused command built nothing; the runs of a folder that was removed say nothing about the next one.
  const runs = [...((there ? old?.runs : old?.runs?.filter((r) => !r.to)) ?? []), { from: now, by: callOf({ call, session, agent }), start: tree && standing(tree) }];
  if (!old || !there) {
    return saveRecord({
      v: 1, dir: path.resolve(dir), key, created: !there, session: session || null, worktree: tree?.root ?? null,
      repo: tree?.repo ?? null, admin: tree?.admin ?? null, at: now, ...latest, runs, file,
    });
  }
  const own = isOwn(old);
  return saveRecord({ ...old, ...latest, runs, created: own, id: own ? identity(statOf(dir)) : undefined, branches: old.branches || old.branch !== latest.branch || undefined, file }, true);
}

/**
 * After the command ran: its run ends, and the folder that is there now, and was not before, is the one it made. The
 * work tree is read again, as the command may have changed branch or commit before it built. Nothing tells when a command
 * in the background ends, so its run stays open. `used`: the command did not name the folder to build in.
 */
export function confirm({ dir, source, session, agent, call, background, used, file, tree = source && !background ? treeOf(source) : null }, env = process.env, now = Date.now()) {
  file ??= fileFor(env, keyOf(dir), tree?.root ?? session);
  const old = load(file);
  if (!old || old.aside || background) return old;
  const by = callOf({ call, session, agent });
  const mine = (old.runs ?? []).findLastIndex((r) => !r.to && r.by === by);
  if (mine < 0) return old; // it was not written down here, so what it wrote shows as a use nobody recorded
  const runs = old.runs.map((r, i) => (i === mine ? { from: r.from, to: now } : r));
  const st = statOf(dir);
  // Moved here, or put here before: not made by the command. A folder of the record that the command replaced counts again.
  const made = !used && old.created && st && old.id !== identity(st) && Number(st.birthtimeMs) >= (old.id ? old.last ?? Infinity : old.at) - 1000;
  const { from, start } = old.runs[mine];
  const { heads, ...moves } = !old.worktree ? {} : movesSince(tree?.root === old.worktree ? start : null, tree);
  // A build replaces what the ones before it left; a command that may not have built, or ran beside another, does not.
  const adds = used || runs.some((r, i) => i !== mine && (!r.to || r.to >= from));
  const join = (list, more) => [...new Set([...(list ?? []), ...more])];
  // `stood` is never replaced: one of its commits may live on in another branch.
  return saveRecord({ ...old, runs, ...moves, ...(heads && { heads: join(adds ? old.heads : [], heads), stood: join(old.stood ?? old.heads, heads) }), ...(made && { id: identity(st) }), file }, true);
}

/** The host refused the command, so it never ran: its run says nothing, and what lies there now is not its work. */
function dropRun({ file }, call) {
  const old = load(file);
  if (old?.runs && !old.aside) saveRecord({ ...old, runs: old.runs.filter((r) => r.to || r.by !== call), file }, true);
}

/**
 * True when Git shows that the recorded work tree was removed: its repository is there and no longer keeps the folder it
 * had for it. A missing path alone shows nothing: the work tree may have moved, or its drive may be away.
 */
export const removed = (rec) => Boolean(rec.worktree && rec.admin && !fs.existsSync(rec.worktree) && fs.existsSync(path.join(rec.repo, 'HEAD')) && !fs.existsSync(rec.admin));

/** Where the recorded work tree is now, or null. */
export function placeOf(rec) {
  if (!rec.worktree || fs.existsSync(rec.worktree)) return rec.worktree;
  const pointer = rec.admin && path.join(rec.admin, 'gitdir');
  const at = pointer && fs.existsSync(pointer) ? path.dirname(path.resolve(rec.admin, fs.readFileSync(pointer, 'utf8').trim())) : null;
  return at && fs.existsSync(at) ? at : null;
}

/** A build into an unknown folder keeps the older ones until its work tree is gone: no time shows that it stopped using one. */
export const ended = (rec) => Boolean(rec.unknown && removed(rec));

/** A build into a folder nobody can name: any older folder may be the one, in every repository when its own is not known. */
function recordUnknown(source, session, env, now = Date.now()) {
  let tree = null;
  try { tree = source ? treeOf(source) : null; } catch { /* a work tree that cannot be read is not known */ }
  saveRecord({ v: 1, unknown: true, worktree: tree?.root ?? null, repo: tree?.repo ?? null, admin: tree?.admin ?? null, session: session || null, at: now, file: fileFor(env, '?', tree?.root ?? session) });
}

/** Every record, each with its file. A record that cannot be read throws: it may name a folder others use. */
export function readRecords(env = process.env) {
  if (!fs.existsSync(recordsDir(env))) return [];
  return fs.readdirSync(recordsDir(env)).filter((f) => f.endsWith('.json')).sort().map((name) => {
    const file = path.join(recordsDir(env), name);
    let rec = null;
    try { rec = JSON.parse(fs.readFileSync(file, 'utf8')); } catch { /* named below */ }
    if (rec?.v !== 1 || !(rec.unknown ? typeof rec.at === 'number' : typeof rec.dir === 'string' && typeof rec.key === 'string')) {
      throw new Error(`${file} is not a readable build folder record, so nothing can be judged; look at it, then remove that one file`);
    }
    return { ...settled(rec), file };
  });
}

/** treeOf, read once for each source; a source without a tree gives null. */
function treesOnce() {
  const trees = new Map();
  return (source) => {
    if (source && !trees.has(source)) trees.set(source, treeOf(source));
    return source ? trees.get(source) : null;
  };
}

/** Hook side, after a shell command: end the runs that recordCommand opened for it, or drop them when it was denied. */
export function endCommand(input, env, open) {
  const background = input.hook_event_name === 'PostToolUse' && Boolean(input.tool_input.run_in_background || input.tool_response?.backgroundTaskId);
  const opened = JSON.parse(fs.readFileSync(open, 'utf8'));
  const denied = input.hook_event_name === 'PermissionDenied';
  if (denied && !input.tool_use_id) return; // which command it was is not known
  const treeAt = treesOnce();
  for (const f of opened) try { if (denied) dropRun(f, input.tool_use_id); else confirm({ ...f, session: input.session_id, agent: input.agent_id, call: input.tool_use_id, background, tree: background ? null : treeAt(f.source) }, env); } catch { /* the run stays open */ }
  fs.rmSync(open, { force: true });
}

/** Hook side, before a shell command. A failure only means the folder is never deleted. */
export function recordCommand(input, env = process.env, folders = recordedFolders(env)) {
  const shell = input.tool_name === 'PowerShell' ? 'powershell' : 'bash';
  const cwd = input.cwd || process.cwd();
  const { found, at, quiet, paths } = readCommand(input.tool_input.command, { cwd, shell });
  const who = { session: input.session_id, agent: input.agent_id, call: input.tool_use_id };
  const treeAt = treesOnce();
  const opened = [];
  const note = ({ dir, source, used }) => {
    const rec = record({ dir, source, ...who, tree: treeAt(source) }, env);
    if (rec) opened.push({ file: rec.file, dir, source, used });
  };
  const each = (list, fn) => { for (const f of list) try { fn(f); } catch { /* no record, no deletion */ } };
  const named = found.filter((f) => f.dir && !f.used);
  each(named, note);
  each(new Set(found.filter((f) => !f.dir).map((f) => f.source)), (source) => recordUnknown(source, input.session_id, env));
  if (!quiet) noteUses({ command: input.tool_input.command, cwd, at, found, paths, named, folders, env }, note, treeAt, each);
  if (opened.length) fs.writeFileSync(openFile(who, env), JSON.stringify(opened));
}

/** Whatever the form of the command: a recorded folder that it uses, or whose path stands in its text, is used here too. */
function noteUses({ command, cwd, at, found, paths, named, folders, env }, note, treeAt, each) {
  // A folder the session's environment names goes to every Cargo build that names none itself, whatever starts it.
  for (const name of Object.keys(env)) if (VARIABLE.test(name) && path.isAbsolute(env[name])) found.push({ dir: env[name], source: at, used: true });
  const keyAt = keysOnce();
  const keys = named.map((f) => keyAt(f.dir));
  const others = folders.filter((r) => !keys.some((k) => near(k, r.key)));
  if (!others.length) return;
  const text = plain(command);
  const used = found.filter((f) => f.dir && f.used).map((f) => ({ ...f, key: keyAt(f.dir) }));
  const sources = found.length ? [...new Set(found.map((f) => f.source))] : [at];
  const tree = (source) => (source && !treeAt(source) ? cwd : source); // `cd <build folder> && make` says nothing about the tree
  const words = paths.map((p) => ({ ...p, key: p.dir && keyAt(p.dir), parts: plain(p.word).split('/') }));
  const noted = new Set(); // several worktrees may have a record of one folder
  each(others, (r) => {
    const by = [...used.filter((f) => near(f.key, r.key)), ...words.filter((p) => touches(p, r))].map((f) => f.source);
    const rec = by.length || mentions(text, r) ? load(r.file) : null;
    if (rec && !rec.aside) each(new Set((by.length ? by : sources).map(tree)), (source) => {
      const one = `${rec.key}\n${source}`;
      if (!noted.has(one)) note({ dir: rec.dir, source, used: true });
      noted.add(one);
    });
  });
}

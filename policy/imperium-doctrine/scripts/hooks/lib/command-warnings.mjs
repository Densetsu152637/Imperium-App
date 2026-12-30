// Warnings about a shell command before it runs; they never block. A write to a fixed name directly in /tmp (other
// sessions share it), and a `git commit` of files holding conflict markers. git is started only for a commit.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { str } from './hook-io.mjs';
import { parseScript, parseShell } from './shell-parse.mjs';

const OUTPUT_TOOLS = new Set(['curl', 'sort', 'gcc', 'g++', 'clang', 'rustc', 'ffmpeg']);

/** The files one command writes through its own arguments: tee, cp and mv targets, and `-o` of a few tools. */
function argumentTargets([program, ...args]) {
  const name = program.split(/[\\/]/).at(-1);
  const plain = args.filter((arg) => !arg.startsWith('-'));
  if (name === 'tee') return plain;
  if (name === 'cp' || name === 'mv') return plain.length > 1 ? [plain.at(-1)] : [];
  if (!OUTPUT_TOOLS.has(name) && !(name === 'go' && args[0] === 'build')) return [];
  return args.flatMap((arg, i) => {
    if (arg === '-o' || arg === '--output') return args[i + 1] ? [args[i + 1]] : [];
    return arg.startsWith('--output=') ? [arg.slice('--output='.length)] : [];
  });
}

/** The first fixed file directly in /tmp that the command writes, or ''. */
export function fixedTmpWrite(command, shell = 'bash') {
  const { cmds, writes } = parseScript(command, { shell });
  return [...writes, ...cmds.flatMap(({ words }) => argumentTargets(words))]
    .find((file) => /^\/tmp\/[^/$`*?{}\x00-\x1f]+$/.test(file) && !file.includes('XXX')) ?? '';
}

const winPath = (dir) => (process.platform === 'win32' ? dir.replace(/^\/([a-z])(\/|$)/i, '$1:/') : dir);

const VALUE_OPTIONS = /^(?:-[a-zA-Z]*[mFCct]|--(?:message|file|reuse-message|reedit-message|author|date|template|trailer))$/;

/** `{ all, only }` of `git commit` arguments: whether tracked changes are taken too, and any paths it names. */
function commitArgs(args) {
  let all = false;
  const only = [];
  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === '--') return { all, only: [...only, ...args.slice(i + 1)] };
    if (args[i] === '--all' || /^-[b-ln-suv-z]*a/.test(args[i])) all = true;
    if (VALUE_OPTIONS.test(args[i])) i += 1;
    else if (!args[i].startsWith('-')) only.push(args[i]);
  }
  return { all, only };
}

/** Add what one `git add` names to `target`. A dry run or an interactive add names nothing; a form that only git
 *  could list (every file, tracked files, a pattern) makes the target unsure. */
function addArgs(args, dir, target) {
  if (args.some((a) => /^(?:-[a-zA-Z]*[npie]|--(?:dry-run|patch|interactive|edit))$/.test(a))) return;
  for (const arg of args) {
    if (/^(?:-[a-zA-Z]*[Au]|--(?:all|update|pathspec-from-file.*))$|^:|[*?[\]{}$`~]/.test(arg)) target.unsure = true;
    else if (!arg.startsWith('-')) target.added.push(path.resolve(dir, winPath(arg)));
  }
}

/** What the first `git commit` in the command takes, as `{ dir, all, added, only }`, or null. */
function commitTarget(command, cwd, shell) {
  let dir = cwd;
  const target = { all: false, added: [], unsure: false };
  for (const words of parseShell(command, { shell })) {
    if (/^(?:cd|pushd|Set-Location)$/i.test(words[0]) && words[1]) dir = path.resolve(dir, winPath(words.at(-1)));
    if (!/(?:^|[\\/])git(?:\.exe)?$/i.test(words[0])) continue;
    let at = 1;
    let here = dir;
    for (; words[at]?.startsWith('-'); at += 1) {
      if (words[at] === '-C') here = path.resolve(here, winPath(words[at + 1] ?? '.'));
      if (words[at] === '-C' || words[at] === '-c') at += 1;
    }
    if (words[at] === 'add') addArgs(words.slice(at + 1), here, target);
    if (words[at] !== 'commit') continue;
    const { all, only } = commitArgs(words.slice(at + 1));
    return { dir: here, all, added: target.added, unsure: target.unsure, only: only.map((a) => path.resolve(here, winPath(a))) };
  }
  return null;
}

const MARKS = [/^<{7}(?: |\r?$)/, /^={7}\r?$/, /^>{7}(?: |\r?$)/];
const DOCUMENT = /\.(?:md|mdx|markdown|rst|adoc|txt)$/i;

/** True when the added lines hold all three kinds of conflict marker; in a document, outside fenced code blocks. */
export function conflicted(lines, document) {
  const kinds = new Set();
  let fence = '';
  for (const { text, added } of lines) {
    const mark = document && /^ {0,3}(`{3,}|~{3,})/.exec(text)?.[1];
    if (mark && !fence) fence = mark;
    else if (mark && mark.startsWith(fence)) fence = '';
    const kind = added && !fence ? MARKS.findIndex((m) => m.test(text)) : -1;
    if (kind >= 0) kinds.add(kind);
  }
  return kinds.size === MARKS.length;
}

// Bounds of the check: a larger file or diff, or a later file, is not looked at.
const MAX_BYTES = 1024 * 1024;
const MAX_FILES = 20;

/** Files of a `-U0` diff whose added lines hold all three kinds of marker. */
function markedInDiff(diff) {
  const files = new Map();
  let lines = null;
  let header = true;
  for (const line of diff.split('\n')) {
    if (line.startsWith('diff --git ')) header = true;
    else if (header && line.startsWith('+++ ')) files.set(line.slice(6).trim(), lines = []);
    else if (line.startsWith('@@')) header = false;
    else if (!header && line[0] === '+') lines.push({ text: line.slice(1), added: true });
  }
  return [...files].filter(([, added]) => conflicted(added, false)).map(([file]) => file);
}

/** True when the file on disk holds the markers; false for a folder, a missing file or one over the size limit. */
function markedOnDisk(file) {
  try {
    const stat = fs.statSync(file);
    if (!stat.isFile() || stat.size > MAX_BYTES) return false;
    return conflicted(fs.readFileSync(file, 'utf8').split('\n').map((text) => ({ text, added: true })), DOCUMENT.test(file));
  } catch {
    return false;
  }
}

/** The folder holding `.git` at or above `dir`, which diff paths are relative to. */
function workTree(dir) {
  for (let at = path.resolve(dir); ; at = path.dirname(at)) {
    if (fs.existsSync(path.join(at, '.git')) || path.dirname(at) === at) return at;
  }
}

/**
 * The files the commit takes that hold conflict markers. One git call: the diff of what is staged (or of the tracked
 * files, for `-a` and named paths). Files a `git add` names are read from disk, without git. A document marked in the
 * diff is read from disk too, to see its code blocks.
 */
export function markedFiles({ dir, all, added, unsure, only }) {
  if (unsure || added.length > MAX_FILES || added.some((file) => fs.statSync(file, { throwIfNoEntry: false })?.isDirectory())) return [];
  const root = workTree(dir);
  const named = added.map((file) => path.relative(root, file).split(path.sep).join('/'));
  const range = all || only.length ? 'HEAD' : '--cached';
  const diff = execFileSync('git', ['-c', 'core.quotePath=false', 'diff', range, '-U0', '--no-color', '--no-ext-diff', '--no-textconv', '--src-prefix=a/', '--dst-prefix=b/', '--', ...only],
    { cwd: dir, encoding: 'utf8', timeout: 3000, maxBuffer: MAX_BYTES, stdio: ['ignore', 'pipe', 'ignore'] });
  const staged = markedInDiff(diff).filter((file) => !named.includes(file)).slice(0, MAX_FILES)
    .filter((file) => !DOCUMENT.test(file) || markedOnDisk(path.join(root, file)));
  return [...staged, ...named.filter((file, i) => markedOnDisk(added[i]))];
}

function conflictWarning(command, cwd, shell) {
  if (!/\bcommit\b/.test(command)) return '';
  const target = commitTarget(command, cwd, shell);
  if (!target) return '';
  const files = markedFiles(target);
  return files.length ? `Conflict markers in files about to be committed: ${files.slice(0, 5).join(', ')}. Resolve them before the commit. The call is unchanged.` : '';
}

/** The warnings for a PreToolUse shell call; [] in the ordinary case and on any failure. */
export function commandWarnings(input) {
  const command = str(input.tool_input?.command);
  const warnings = [];
  if (!command) return warnings;
  const shell = input.tool_name === 'PowerShell' ? 'powershell' : 'bash';
  try {
    const file = fixedTmpWrite(command, shell);
    if (file) warnings.push(`This command writes ${file}, a fixed name in the shared /tmp that another session can overwrite. Use your session's own scratch folder, or mktemp. The call is unchanged.`);
  } catch { /* advisory only */ }
  try {
    const marked = conflictWarning(command, str(input.cwd) || process.cwd(), shell);
    if (marked) warnings.push(marked);
  } catch { /* not a repository, or git is missing */ }
  return warnings;
}

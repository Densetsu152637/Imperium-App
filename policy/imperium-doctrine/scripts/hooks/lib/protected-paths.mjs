// Write guard for implementers: `.doctrine/protected-paths` of the repository that holds the target names what an
// implementer subagent may not change with an editor tool (Edit, Write, NotebookEdit, apply_patch). One glob per line,
// no comments; an absent file means no guard. Root and every other role pass. Shell writes, MCP file writers and hard
// links are not seen, so this stops mistakes, not intent. Called by intake-gate.mjs and owner-edit-gate.mjs.
import fs from 'node:fs';
import path from 'node:path';
import { isSubagent, preToolDecision, str } from './hook-io.mjs';

export const LIST_FILE = '.doctrine/protected-paths';
const IMPLEMENTER = /^(?:doctrine[:-])?implementer$/i;
const EDIT_TOOLS = new Set(['Edit', 'Write', 'NotebookEdit']);
const PATCH_TARGET = /^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+)$/gm;
const MAX_LINKS = 40;
const WINDOWS = process.platform === 'win32';
/** Windows and macOS file systems ignore case by default. */
const IGNORE_CASE = WINDOWS || process.platform === 'darwin';

const missing = (error) => error.code === 'ENOENT' || error.code === 'ENOTDIR';

/** The names the file system opens: Windows drops a stream suffix and trailing dots and spaces from a name. */
function lexical(raw, cwd) {
  const absolute = path.resolve(cwd, raw);
  if (!WINDOWS) return path.isAbsolute(raw) ? raw : `${path.resolve(cwd)}/${raw}`;
  const { root } = path.parse(absolute);
  const names = absolute.slice(root.length).split(path.sep).map((n) => n.split(':')[0].replace(/[. ]+$/, ''));
  return path.join(root, ...names);
}

/** Where a write to `file` (absolute) lands: links are followed one name at a time, so `..` after a link is right. */
function physical(file, depth = 0) {
  if (depth > MAX_LINKS) throw new Error('too many links');
  const { root } = path.parse(file);
  let current = root;
  // A substituted drive's root is resolved first: a new file directly under it has no existing name to expand it.
  try { current = fs.realpathSync.native(root); } catch { /* an absent drive stays as named */ }
  let exists = true;
  for (const name of file.slice(root.length).split(WINDOWS ? /[\\/]/ : '/')) {
    if (!name || name === '.') continue;
    if (name === '..') { current = path.dirname(current); exists = true; continue; }
    const next = path.join(current, name);
    let stat = null;
    if (exists) {
      try { stat = fs.lstatSync(next); } catch (e) { if (!missing(e)) throw e; }
    }
    if (stat?.isSymbolicLink()) {
      const target = fs.readlinkSync(next);
      current = physical(path.isAbsolute(target) ? target : `${current}${path.sep}${target}`, depth + 1);
      exists = fs.existsSync(current);
    } else {
      // The native real path gives the stored case, and expands short names and substituted drives.
      // Some volumes have no such lookup: the name stays as given, which still matches (only short names are lost).
      current = next;
      if (stat) try { current = fs.realpathSync.native(next); } catch { /* keep the name */ }
      exists = Boolean(stat);
    }
  }
  return current;
}

/** The nearest folder above `file` that holds `.git` (a folder, or a file in a worktree), or null. */
function repositoryOf(file) {
  for (let dir = path.dirname(file); ; dir = path.dirname(dir)) {
    if (fs.existsSync(path.join(dir, '.git'))) return dir;
    if (dir === path.dirname(dir)) return null;
  }
}

/** The globs of a repository, or null without a list. Throws when the list is there and cannot be read as UTF-8. */
function readList(repo) {
  let text;
  try {
    text = fs.readFileSync(path.join(repo, LIST_FILE), 'utf8');
  } catch (e) {
    if (missing(e)) return null;
    throw e;
  }
  // Another encoding, such as the UTF-16 of Windows PowerShell's `>`, would give globs that match nothing.
  if (/[\0\uFFFD]/.test(text)) throw new Error('not UTF-8 text');
  return text.replace(/^\uFEFF/, '').split('\n').map((line) => line.trim()).filter(Boolean);
}

/** A glob over `/`-separated paths from the repository root. `**` crosses folders; a trailing `/` covers a folder. */
export function globRegExp(glob, ignoreCase = IGNORE_CASE) {
  let pattern = glob.replace(/\\/g, '/').replace(/^(?:\.?\/)+/, '');
  if (pattern.endsWith('/')) pattern += '**';
  const source = pattern.split(/(\*\*\/|\*\*|\*|\?)/).map((part) => {
    if (part === '**/') return '(?:[^/]*/)*';
    if (part === '**') return '.*';
    if (part === '*') return '[^/]*';
    if (part === '?') return '[^/]';
    return part.replace(/[.+^${}()|[\]\\]/g, '\\$&');
  }).join('');
  return new RegExp(`^${source}$`, ignoreCase ? 'i' : '');
}

/** The line that protects `file` in the repository that holds it, or null. The list protects itself. */
function protection(file) {
  const repo = repositoryOf(file);
  if (!repo) return null;
  let globs;
  try {
    globs = readList(repo);
  } catch (e) {
    return { unreadable: `${path.join(repo, LIST_FILE)} cannot be read (${e.code ?? e.message})` };
  }
  if (!globs) return null;
  const relative = path.relative(repo, file).split(path.sep).join('/');
  const glob = [LIST_FILE, ...globs].find((g) => globRegExp(g).test(relative));
  return glob ? { relative, glob } : null;
}

const deny = (reason) => preToolDecision('deny', `DOCTRINE-DENY:protected-path: ${reason}`);

function targetsOf(input) {
  const tool = str(input.tool_name);
  if (tool === 'apply_patch') return [...str(input.tool_input?.command).matchAll(PATCH_TARGET)].map((m) => m[1].trim());
  if (!EDIT_TOOLS.has(tool)) return null;
  return [str(input.tool_input?.file_path ?? input.tool_input?.notebook_path)].filter(Boolean);
}

/** The refusal of an implementer's edit of a protected path, or null. Fails closed for implementers only. */
export function protectedDenial(input) {
  if (!isSubagent(input) || !IMPLEMENTER.test(str(input.agent_type))) return null;
  const targets = targetsOf(input);
  if (!targets) return null;
  try {
    const cwd = str(input.cwd) || process.cwd();
    // A patch whose targets cannot be read is refused where a list exists.
    if (str(input.tool_name) === 'apply_patch' && !targets.length) {
      const probe = protection(path.join(physical(lexical(cwd, cwd)), LIST_FILE));
      return probe ? deny('The patch names no file this guard can read. Use the standard apply_patch headers.') : null;
    }
    for (const target of targets) {
      const named = lexical(target, cwd);
      // Both the path as named and where it lands: a protected link must not be a way out, nor a link a way in.
      for (const file of new Set([path.resolve(named), physical(named)])) {
        const found = protection(file);
        if (found?.unreadable) return deny(`${found.unreadable}, so no implementer edit is allowed there. Report it to root.`);
        if (found) return deny(`${found.relative} is protected by "${found.glob}" in ${LIST_FILE}; implementers do not change it. Report the needed change to root.`);
      }
    }
    return null;
  } catch (e) {
    return deny(`The target cannot be checked against ${LIST_FILE} (${String(e?.code ?? e?.message ?? e).slice(0, 80)}). Report it to root.`);
  }
}

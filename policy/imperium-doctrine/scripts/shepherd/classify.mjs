#!/usr/bin/env node
// Deterministic permission-request classifier for the `shepherd-local` workflow (DCT-ORIGWF/20, owner scope OD6):
// a request is `confined` only when it is a plain file read or write whose every path resolves, with symlinks,
// junctions, case and 8.3 names followed, inside the session's own environment folders. Everything else, and any
// doubt or exception, is `escalate`. The workflow's agent runs this and obeys it; it never overrides it.
//
// CLI (always prints one JSON line; any failure prints an escalate or an error object, never a bare crash):
//   node classify.mjs classify --folders <json-file> --session <id> < request.json   -> { decision, rule?, reason? }
//   node classify.mjs folders  --file <json-file>                                    -> { ok, folders? , reason? }
// Request: { session_id, tool, args } (args object or JSON string). Folders file: a JSON array of path strings.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { isMain } from '../hooks/lib/hook-io.mjs';

/** Tools whose arguments are plain file paths; each maps to its rule and the argument keys that carry paths. */
export const FILE_TOOLS = {
  read_file: { rule: 'confined-read', paths: ['path', 'file_path'] },
  list_directory: { rule: 'confined-list', paths: ['path'] },
  list_dir: { rule: 'confined-list', paths: ['path'] },
  write_file: { rule: 'confined-write', paths: ['path', 'file_path'] },
  edit_file: { rule: 'confined-write', paths: ['path', 'file_path'] },
  create_directory: { rule: 'confined-write', paths: ['path'] },
  copy_file: { rule: 'confined-copy', paths: ['source', 'destination'], all: true },
};
/** Non-path data arguments a file tool may carry. Any other key makes the request unparseable. */
const DATA_KEYS = new Set(['content', 'text', 'old_string', 'new_string', 'old_text', 'new_text', 'offset', 'limit', 'encoding', 'overwrite', 'replace_all']);

const escalate = (reason) => ({ decision: 'escalate', reason });

/** The environment: platform, filesystem calls and home, all replaceable by tests. */
export function realEnv() {
  return {
    platform: process.platform,
    realpath: (p) => fs.realpathSync.native(p),
    lstat: (p) => fs.lstatSync(p),
    home: os.homedir(),
  };
}

const flavour = (env) => (env.platform === 'win32' ? path.win32 : path.posix);

/** Why a raw path string cannot be considered at all, or null. */
function badPath(raw, env) {
  if (typeof raw !== 'string' || !raw.trim()) return 'path is not a non-empty string';
  if (raw.includes('\0')) return 'path contains NUL';
  if (/[*?[\]{}<>|"`$%]/.test(raw) || raw.startsWith('~')) return 'path contains a glob, variable or shell character';
  if (raw.split(/[\\/]+/).some((c) => c === '..')) return 'path contains ..';
  if (env.platform === 'win32') {
    if (/^[\\/]{2}/.test(raw)) return 'UNC, device or extended-length path';
    if (!/^[a-zA-Z]:[\\/]/.test(raw)) return 'no drive letter (drive-relative or root-relative path)';
    if (raw.slice(2).includes(':')) return 'alternate data stream';
    if (/[. ](?=[\\/]|$)/.test(raw)) return 'trailing dot or space in a component';
  } else if (raw.includes('\\') && !raw.startsWith('/')) {
    return 'not an absolute path';
  }
  if (!flavour(env).isAbsolute(raw)) return 'relative path';
  return null;
}

/** Real path of `raw`: the longest existing prefix resolved by the OS, then the not-yet-existing tail appended. Throws on doubt. */
export function resolveReal(raw, env = realEnv()) {
  const bad = badPath(raw, env);
  if (bad) throw new Error(bad);
  const p = flavour(env);
  const norm = p.normalize(env.platform === 'win32' ? raw.replace(/\//g, '\\') : raw);
  const tail = [];
  let cur = norm;
  for (;;) {
    try {
      const real = env.realpath(cur);
      return tail.length ? p.join(real, ...tail.reverse()) : real;
    } catch (e) {
      if (e?.code !== 'ENOENT' && e?.code !== 'ENOTDIR') throw e;
      let exists = true;
      try { env.lstat(cur); } catch (e2) { if (e2?.code === 'ENOENT') exists = false; else throw e2; }
      if (exists) throw new Error('dangling link');
      const parent = p.dirname(cur);
      if (parent === cur) throw new Error('no existing ancestor');
      tail.push(p.basename(cur));
      cur = parent;
    }
  }
}

const comps = (real, env) => {
  const p = flavour(env);
  const { root } = p.parse(real);
  const rest = real.slice(root.length).split(/[\\/]+/).filter(Boolean);
  const parts = [root, ...rest];
  return env.platform === 'win32' ? parts.map((c) => c.toLowerCase()) : parts;
};

/** Component-wise containment of resolved `real` inside resolved `folder` (a string prefix is not containment). */
export function isInside(real, folder, env = realEnv()) {
  const a = comps(real, env);
  const b = comps(folder, env);
  return a.length >= b.length && b.every((c, i) => a[i] === c);
}

/**
 * Validate the environment's folder set and return it resolved. Refuses an empty set, a non-absolute or missing
 * folder, a filesystem or drive root, the user's home, and any folder that contains the home or a protected dir
 * (the plugin and memory directories live under `<home>/.claude`; `protect` adds more).
 * @returns {{ ok: true, folders: string[] } | { ok: false, reason: string }}
 */
export function validateFolders(list, { protect = [], env = realEnv() } = {}) {
  try {
    if (!Array.isArray(list) || !list.length) return { ok: false, reason: 'no folders' };
    const p = flavour(env);
    const home = env.realpath(env.home);
    const guarded = [home, p.join(home, '.claude'), ...protect.map((x) => { try { return env.realpath(x); } catch { return x; } })];
    const out = [];
    for (const f of list) {
      const bad = badPath(f, env);
      if (bad) return { ok: false, reason: `folder ${JSON.stringify(f)}: ${bad}` };
      const real = env.realpath(f);
      if (p.parse(real).root === real) return { ok: false, reason: `folder ${real} is a filesystem root` };
      for (const g of guarded) {
        if (isInside(g, real, env)) return { ok: false, reason: `folder ${real} is or contains ${g}` };
      }
      out.push(real);
    }
    return { ok: true, folders: out };
  } catch (e) {
    return { ok: false, reason: `folder set unresolvable: ${e.message}` };
  }
}

function categorise(tool, args) {
  const text = `${tool} ${typeof args === 'string' ? args : JSON.stringify(args ?? '')}`;
  if (/\bgit\b[^\n]*\bpush\b/i.test(text)) return 'push';
  if (/download|pull_model|hf_|huggingface/i.test(text)) return 'model-download';
  if (/setting|config|permission_mode|set_/i.test(tool)) return 'settings';
  if (/fetch|http|url|web|net|curl|wget|ssh|socket|download/i.test(text)) return 'network';
  if (/delete|remove|\brm\b|rmdir|unlink|move/i.test(text)) return 'delete';
  if (/run_command|exec|shell|bash|powershell|spawn|command/i.test(tool)) return 'execution';
  return 'unlisted-tool';
}

/**
 * Classify one permission request against the session's folders, resolving paths now (call immediately before
 * answering). Never throws: any exception escalates.
 * @param {{ session_id?: string, tool?: string, args?: object|string }} request
 * @param {string[]} folders resolved folders from validateFolders (taken from the environment record only)
 * @param {{ ownSession?: string, env?: object }} ctx
 * @returns {{ decision: 'confined', rule: string } | { decision: 'escalate', reason: string }}
 */
export function classify(request, folders, { ownSession, env = realEnv() } = {}) {
  try {
    if (!request || typeof request !== 'object') return escalate('unparseable request');
    if (!ownSession || request.session_id !== ownSession) return escalate('foreign-session');
    if (!Array.isArray(folders) || !folders.length) return escalate('no folders');
    let args = request.args;
    if (typeof args === 'string') { try { args = JSON.parse(args); } catch { return escalate(`unparseable arguments (${categorise(request.tool, request.args)})`); } }
    const spec = typeof request.tool === 'string' && Object.hasOwn(FILE_TOOLS, request.tool) ? FILE_TOOLS[request.tool] : null;
    if (!spec) return escalate(categorise(request.tool, args));
    if (!args || typeof args !== 'object' || Array.isArray(args)) return escalate('unparseable arguments');
    const targets = [];
    for (const [k, v] of Object.entries(args)) {
      if (spec.paths.includes(k)) targets.push(v);
      else if (!DATA_KEYS.has(k)) return escalate(`unknown argument ${JSON.stringify(k)}`);
    }
    if (!targets.length || spec.all && targets.length !== spec.paths.length) return escalate('targets cannot all be listed');
    for (const t of targets) {
      let real;
      try { real = resolveReal(t, env); } catch (e) { return escalate(`unresolvable path: ${e.message}`); }
      if (!folders.some((f) => isInside(real, f, env))) return escalate(`outside the session folders: ${real}`);
      if (comps(real, env).some((c) => { const l = c.toLowerCase(); return l === '.git' || l === '.claude'; })) return escalate(`git or Claude control path: ${real}`);
      if (spec.rule !== 'confined-read' && spec.rule !== 'confined-list') {
        let st = null;
        try { st = env.lstat(real); } catch (e) { if (e?.code !== 'ENOENT' && e?.code !== 'ENOTDIR') throw e; }
        if (st && st.nlink > 1 && !st.isDirectory()) return escalate(`hard-linked file: ${real}`);
      }
    }
    return { decision: 'confined', rule: spec.rule };
  } catch (e) {
    return escalate(`classifier error: ${e?.message ?? e}`);
  }
}

// ---- CLI ----
const arg = (argv, name) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : undefined; };
const readJson = (file) => JSON.parse(fs.readFileSync(file, 'utf8'));

function main(argv) {
  const [cmd] = argv;
  try {
    if (cmd === 'folders') return validateFolders(readJson(arg(argv, '--file')));
    if (cmd === 'classify') {
      const v = validateFolders(readJson(arg(argv, '--folders')));
      if (!v.ok) return escalate(`folder set refused: ${v.reason}`);
      return classify(JSON.parse(fs.readFileSync(0, 'utf8')), v.folders, { ownSession: arg(argv, '--session') });
    }
    return escalate('usage: classify.mjs classify --folders <file> --session <id> | folders --file <file>');
  } catch (e) {
    return escalate(`classifier error: ${e?.message ?? e}`);
  }
}

if (isMain(import.meta.url)) {
  process.stdout.write(`${JSON.stringify(main(process.argv.slice(2)))}\n`);
}

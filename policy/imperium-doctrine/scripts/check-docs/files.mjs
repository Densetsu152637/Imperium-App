// File listing, path normalisation and --paths scoping for the docs checker.
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, statSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';
import { CONFIG } from './config.mjs';

/** Path with forward slashes on every platform. */
export const toPosix = (p) => p.split(sep).join('/');

/** Repository files (git-tracked when root is a checkout top level, else a directory walk), root-relative posix paths. */
export function listFiles(root) {
  try {
    const top = execFileSync('git', ['rev-parse', '--show-toplevel'], { cwd: root, stdio: ['ignore', 'pipe', 'ignore'] })
      .toString().trim();
    if (resolve(top) === resolve(root)) {
      return execFileSync('git', ['ls-files', '-z'], { cwd: root, maxBuffer: 1 << 28 })
        .toString().split('\0').filter(Boolean).filter((f) => existsSync(join(root, f)));
    }
  } catch { /* not a git checkout: walk */ }
  const out = [];
  const walk = (dir) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      if (e.name === '.git' || e.name === 'node_modules') continue;
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else out.push(toPosix(relative(root, full)));
    }
  };
  walk(root);
  return out;
}

function globToRegex(g) {
  let s = '';
  for (let i = 0; i < g.length; i++) {
    const c = g[i];
    if (c === '*') {
      if (g[i + 1] === '*') { s += '.*'; i++; if (g[i + 1] === '/') i++; } else s += '[^/]*';
    } else if (c === '?') s += '[^/]';
    else s += c.replace(/[.+^${}()|[\]\\]/g, '\\$&');
  }
  return new RegExp(`^${s}$`);
}

/** Predicate for the --paths scope: files, directories or globs; no patterns means everything. */
export function makeScope(patterns, root) {
  if (!patterns.length) return () => true;
  const matchers = patterns.map((raw) => {
    let p = toPosix(raw).replace(/^\.\//, '').replace(/\/+$/, '');
    try { if (statSync(join(root, p)).isDirectory()) p += '/**'; } catch { /* glob or file */ }
    return globToRegex(p);
  });
  return (f) => matchers.some((m) => m.test(f));
}

/** Markdown files the checker did not count because git does not track them yet. */
export function uncountedFiles(root) {
  try {
    return execFileSync('git', ['ls-files', '-z', '--others', '--exclude-standard', '--', '*.md'], { cwd: root, stdio: ['ignore', 'pipe', 'ignore'] })
      .toString().split('\0').filter((f) => f && !CONFIG.excludeDirs.some((d) => f.startsWith(`${d}/`)));
  } catch { return []; }
}

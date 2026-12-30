// What Cargo writes into a target folder, and from which sources it built what lies there. The rules name what is known;
// every other file is a reason to keep the whole folder, so a kind of file nobody thought of is never lost.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { keyOf, plain, within } from '../hooks/lib/build-record.mjs';

/** Cargo writes this file only into a target folder that it makes itself, never into one that is already there. */
const MARKER = /^Signature: 8a477f597d28d172789f06886806bc55\r?\n# This file is a cache directory tag created by cargo\./;
export const isMarker = (file) => Boolean(fs.lstatSync(file, { throwIfNoEntry: false })?.isFile()) && MARKER.test(fs.readFileSync(file, 'utf8'));

/**
 * Everything in a folder, read without following a link: [{ rel, folder }] and [{ rel, size, mtimeMs, ctimeMs, ino, link }].
 * It is also the folder's fingerprint: `ctimeMs` shows a write whose file time was set back, and moving the folder changes none of it.
 */
export function walk(root) {
  const entries = [];
  const stack = [''];
  while (stack.length) {
    const at = stack.pop();
    for (const e of fs.readdirSync(path.join(root, at), { withFileTypes: true })) {
      const rel = at ? `${at}/${e.name}` : e.name;
      const file = path.join(root, rel);
      if (e.isDirectory() && !e.isSymbolicLink()) {
        stack.push(rel);
        entries.push({ rel, folder: true });
      } else {
        const { size, mtimeMs, ctimeMs, ino } = fs.lstatSync(file);
        entries.push({ rel, size, mtimeMs, ctimeMs, ino, link: e.isSymbolicLink() ? fs.readlinkSync(file) : null });
      }
    }
  }
  return entries;
}
const lines = (entries) => entries.map((e) => JSON.stringify(e)).sort();
/** True when two walks of one folder read the same. */
export function sameTree(a, b) {
  const [x, y] = [lines(a), lines(b)];
  return x.length === y.length && x.every((line, i) => line === y[i]);
}

const HASH = '[0-9a-f]{16}';
/** Cargo makes one of these in each `<profile>` or `<triple>/<profile>` folder; the names of those are free. */
const PROFILE_SIGNS = ['.cargo-lock', '.cargo-build-lock', '.cargo-artifact-lock', '.fingerprint'];
/** Newer Cargo keeps all of one build unit together: `fingerprint`, `run` for a build script that ran, and `out`. */
const UNIT = `build/[^/]+/${HASH}`;
const TOP = /^(?:\.rustc_info\.json|\.rustdoc_fingerprint\.json|\.future-incompat-report\.json|cargo-timings\/cargo-timing(?:-[\w.-]+)?\.html|(?:[^/]+\/)?package\/[^/]+-\d[^/]*\.crate)$/i;
/** The next three are read from the profile folder on. */
const FIXED = new RegExp(`^(?:${[
  '\\.cargo-(?:artifact-|build-)?lock',
  `(?:\\.fingerprint/[^/]+-${HASH}|${UNIT}/fingerprint)/(?:invoked\\.timestamp|(?:[a-z]+-)*(?:lib|bin|test|bench|example|build-script)-[\\w-]+(?:\\.json)?)`,
  'incremental/[^/]+-[0-9a-z]+/s-[0-9a-z-]+(?:\\.lock|/(?:[0-9a-z]+\\.(?:o|dwo|bc)|(?:dep-graph|query-cache|work-products)(?:\\.part)?\\.bin|metadata\\.rmeta))',
  `(?:build/[^/]+-${HASH}|${UNIT}/run)/(?:invoked\\.timestamp|output|stdout|root-output|stderr)`,
  `(?:deps|examples)/[^/]+-${HASH}\\.dSYM/Contents/(?:Info\\.plist|Resources/(?:DWARF|Relocations)/.+)`,
].join('|')})$`, 'i');
const OUT = new RegExp(`^(?:build/[^/]+-${HASH}|${UNIT})/(?=out/)`, 'i');
const OUTPUT = new RegExp(`^(?:(?:deps|examples|build/[^/]+-${HASH}|${UNIT}/out)/)?[^/]+$`, 'i');
/** The endings of what rustc and the linker write; an executable has none outside Windows. */
const ENDING = /(?:\.d|\.exe|\.pdb|\.dll(?:\.lib|\.exp)?|\.lib|\.exp|\.rlib|\.rmeta|\.a|\.so|\.dylib|\.wasm|\.dwp|\.long-type-[0-9a-f]+\.txt|(?:\.[\w-]+)*\.rcgu\.(?:o|dwo))$/i;
const HASHED = new RegExp(`-${HASH}$`, 'i');

const DOC_FILE = /^(?:\.lock|static\.files\/[\w.-]+-[0-9a-f]{8}(?:\.[a-z0-9]+)+|(?:search\.index|search\.desc|trait\.impl|type\.impl)\/.+\.js|(?:.+\/)?(?:sidebar-items|search-index|crates|src-files)[\d.]*\.js)$/i;
const DOC_PAGE = /<meta name="generator" content="rustdoc">|^<!DOCTYPE html>\s*<html lang="en">\s*<head>\s*<meta http-equiv="refresh"[^>]*>\s*<title>Redirection<\/title>/i;

function start(file, bytes) {
  const fd = fs.openSync(file, 'r');
  try {
    const b = Buffer.alloc(bytes);
    return b.toString('utf8', 0, fs.readSync(fd, b, 0, bytes, 0));
  } finally { fs.closeSync(fd); }
}

const stem = (name) => name.replace(ENDING, '');
/** The names one output may have in dep-info: `foo-bar.exe` and `foo_bar.pdb` are `foo_bar`, `libfoo.rlib` may be `foo`. */
const unitNames = (name) => {
  const one = stem(name).replace(/-/g, '_').toLowerCase();
  return [one, one.replace(/^lib/, '')];
};
const depInfoIn = (dir) => (fs.existsSync(dir) ? fs.readdirSync(dir).filter((n) => n.endsWith('.d')) : []);
/** Build scripts may write anything into `out`, but only before Cargo writes down that the script ended. */
const SLACK_MS = 2000;

/**
 * A test for one folder: what the file `rel` (forward slashes, below the folder) is: 'dep-info', 'copied' when its time
 * does not show when Cargo ran (a build script may copy files with theirs), 'other' for anything else that Cargo wrote, or null. What a deletion that was cut off left has lost the files that prove the others, so
 * there only the names are asked (`partial`).
 */
export function cargoFiles(root, partial) {
  const cached = (make, known = new Map()) => (dir) => {
    if (!known.has(dir)) known.set(dir, make(dir));
    return known.get(dir);
  };
  const isProfile = cached((dir) => PROFILE_SIGNS.some((n) => fs.existsSync(path.join(root, dir, n))));
  const units = cached((dir) => new Set(depInfoIn(dir).flatMap(unitNames)));
  const crates = cached((dir) => new Set([...depInfoIn(dir), ...depInfoIn(path.join(dir, 'deps'))].flatMap((n) => unitNames(stem(n).replace(HASHED, '')))));
  /** A name with a hash belongs to the unit whose dep-info lies beside it; one without, to a crate built in this profile. */
  const built = (dir, name) => unitNames(name).some((n) => (HASHED.test(stem(name)) ? units(dir) : crates(dir)).has(n));
  /** When the build script that owns this `out` folder ended; undefined when no script ran there, null when it did not end. */
  const scriptEnd = (unit) => {
    const run = [path.join(root, unit, 'run'), path.join(root, unit)].find((d) => ['invoked.timestamp', 'root-output'].some((n) => fs.existsSync(path.join(d, n))));
    return run && (fs.lstatSync(path.join(run, 'root-output'), { throwIfNoEntry: false })?.mtimeMs ?? null);
  };
  const other = (yes) => (yes ? 'other' : null);
  const inProfile = (profile, rel, file) => {
    if (FIXED.test(rel)) return 'other';
    const unit = OUT.exec(rel)?.[0];
    if (unit) {
      const end = scriptEnd(path.join(profile, unit));
      if (partial || end !== undefined) return partial || (end !== null && fs.lstatSync(file).mtimeMs <= end + SLACK_MS) ? 'copied' : null;
    }
    const name = path.basename(rel);
    if (!OUTPUT.test(rel) || !/^[\w-]+$/.test(stem(name))) return null;
    if (name.endsWith('.d')) return readDepInfo(file) && 'dep-info';
    return other(partial || built(path.dirname(file), name));
  };
  return (rel) => {
    const file = path.join(root, rel);
    if (/^(?:[^/]+-[^/]+\/)?CACHEDIR\.TAG$/i.test(rel)) return other(isMarker(file));
    if (rel === '.doctrine-owner') return 'copied';
    if (TOP.test(rel)) return 'other';
    const doc = /^(?:[^/]+\/)?doc\/(.+)$/.exec(rel)?.[1];
    if (doc) return other(DOC_FILE.test(doc) || (/\.html$/.test(doc) && DOC_PAGE.test(start(file, 1024))));
    const parts = rel.split('/');
    for (let n = 1; n <= 2 && n < parts.length; n += 1) {
      const profile = parts.slice(0, n).join('/');
      const kind = partial || isProfile(profile) ? inProfile(profile, parts.slice(n).join('/'), file) : null;
      if (kind) return kind;
    }
    return null;
  };
}

const absolute = (p) => path.isAbsolute(p) || /^[a-z]:[\\/]/i.test(p);

/** The paths of sources outside the build's own folder that a dep-info file names, or null when it is no dep-info file. */
function readDepInfo(file) {
  const paths = [];
  let rule = false;
  for (const line of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
    const tree = /^# env-dep:CARGO_MANIFEST_DIR=(.+)$/.exec(line)?.[1];
    if (tree) paths.push(tree.replace(/\\\\/g, '\\'));
    if (!line || line.startsWith('#')) continue;
    const words = line.match(/(?:\\ |\S)+/g) ?? [];
    if (words.some((w) => w.endsWith(':'))) rule = true;
    paths.push(...words.map((w) => w.replace(/\\ /g, ' ').replace(/:$/, '').replace(/^\\\\\?\\(?=[a-z]:)/i, '')).filter((p) => absolute(p) || /^\.\.[\\/]/.test(p)));
  }
  return rule ? paths : null;
}

/**
 * Null when the dep-info files show that the recorded worktree built what lies here, else the reason to keep it. This
 * needs no hook, so it also covers other hosts and builds by hand; it shows the last build of each crate.
 */
export function builtElsewhere(rec, depInfo, ctx) {
  const own = keyOf(rec.worktree);
  const tools = [ctx.env.CARGO_HOME || path.join(os.homedir(), '.cargo'), ctx.env.RUSTUP_HOME || path.join(os.homedir(), '.rustup')].map(keyOf);
  const inside = ctx.worktrees.map((w) => keyOf(w.path)).filter((k) => k !== own && within(k, own));
  const judged = new Map();
  const place = (key) => {
    if (within(key, own)) return inside.some((k) => within(key, k)) ? 'other' : 'own';
    return within(key, rec.key) || tools.some((t) => within(key, t)) ? 'neutral' : 'other';
  };
  let shown = false;
  for (const file of depInfo) {
    for (const p of readDepInfo(file) ?? []) {
      if (!judged.has(p)) {
        const quick = absolute(p) ? place(plain(path.normalize(p))) : 'other';
        judged.set(p, quick === 'other' && absolute(p) ? place(keyOf(p)) : quick);
      }
      if (judged.get(p) === 'other') return `it was built from sources outside its worktree (${p}, named in ${file})`;
      if (judged.get(p) === 'own') shown = true;
    }
  }
  return shown ? null : 'no dep-info file (*.d) in it shows from which worktree it was built';
}

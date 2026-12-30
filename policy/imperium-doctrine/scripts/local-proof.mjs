#!/usr/bin/env node
// A receipt that a local run passed on one exact commit (merge evidence, skill git-publication).
//   local-proof.mjs run --out <file> --base <train> --affected <part: why> ... [--non-rust | --rust-plan <file>] [--approved-plan <file>] -- <program> [<arg> ...] [-- ...]
//   local-proof.mjs verify <file> --head <full sha> [--expect rust|non-rust] [--approved-plan <file>]
//   local-proof.mjs setting    the merge_evidence value for the repository it is run in (plugin option not included)
// Each command is one program with its arguments, started without a shell. Not noticed: a program that hides its own
// failures or runs skipped tests (zero tests only warns), edits restored before the run ends, assume-unchanged and ignored files.
// The receipt is evidence against mistakes, not against a dishonest author: anyone who can run this can also write
// the file. It holds no output, environment variables, usernames or paths; a command that would put one in it is
// refused. Run it inside the repository. Exit 0: ok. 1: a command failed or the receipt is not accepted. 2: refused.
import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { mergeEvidence } from './hooks/lib/merge-evidence.mjs';
import { SELF as ZERO_TESTS, testRunner } from './zero-tests.mjs';

import { runRustJob, rustRouteDigest, validRustProof } from './local-rust-cache.mjs';
import { programName, rustRoute, startCommand } from './local-rust-cache-config.mjs';

const LEGACY = 'local-proof/1';
const SCHEMA = 'local-proof/2';
const READ_ONLY_CARGO = new Set(['--version', '-V', '--help', '-h', 'fmt', 'metadata', 'tree']);
const readOnlyCargo = ([program, ...args]) => programName(program) === 'cargo'
  && READ_ONLY_CARGO.has(args[0]?.startsWith('+') ? args[1] : args[0]);
const rustBuild = (command) => rustRoute(command) && !readOnlyCargo(command);
const SHA = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const USAGE = 'usage: local-proof.mjs run --out <file> --base <train> --affected <part: why> ... [--non-rust | --rust-plan <file>] [--approved-plan <file>] -- <program> [<arg> ...] [-- ...]\n'
  + '       local-proof.mjs verify <file> --head <full sha> [--expect rust|non-rust] [--approved-plan <file>]\n'
  + '       local-proof.mjs setting';
// Programs that can report success for a command that failed.
const WRAPPERS = new Set(['sh', 'bash', 'zsh', 'dash', 'ksh', 'fish', 'csh', 'tcsh', 'cmd', 'powershell', 'pwsh', 'env', 'true']);

class Refusal extends Error {}

function git(args, cwd) {
  const r = spawnSync('git', args, { cwd, encoding: 'utf8' });
  if (r.status !== 0) throw new Refusal(`git ${args[0]} failed; run inside a repository with the named revision`);
  return r.stdout.trim();
}

const snapshot = (cwd) => ({
  commit: git(['rev-parse', 'HEAD'], cwd),
  tree: git(['rev-parse', 'HEAD^{tree}'], cwd),
  status: git(['status', '--porcelain', '--untracked-files=normal'], cwd),
});

const hash = (body) => createHash('sha256').update(JSON.stringify(body)).digest('hex');
const digest = ({ digest: _, ...body }) => hash(body);
const cacheBinding = (receipt, index, command) => hash([receipt.run, receipt.approved, receipt.commit, receipt.tree, receipt.folder, index, command]);

// An absolute path, the home directory, the username or an inline variable assignment.
function personal(word) {
  const flat = word.replace(/\\/g, '/').toLowerCase();
  const home = os.homedir().replace(/\\/g, '/').toLowerCase();
  let user = '';
  try { user = os.userInfo().username.toLowerCase(); } catch { /* no passwd entry */ }
  return (home.length > 1 && flat.includes(home))
    || (user.length > 2 && flat.split(/[^\p{L}\p{N}_-]+/u).includes(user))
    || /(?:^|[\s="'])(?:[a-z]:\/|\/\/[^/\s]|~\/|\/[^/\s"']+\/)/.test(flat)
    || /(?:^|[\s;&|])[a-z_][a-z0-9_]*=/i.test(word.replace(/(^|\s)-[^\s=]*=/g, '$1'));
}

function hidesExit([program, ...args]) {
  return /[\s|&;<>]/.test(program)
    || WRAPPERS.has(path.basename(program).toLowerCase().replace(/\.exe$/, ''))
    || args.some((a) => /^(?:\||\|\||\|&|&|&&|;)$/.test(a));
}

function parseRun(argv) {
  const opts = { commands: [], affected: [] };
  let i = 0;
  for (; i < argv.length && argv[i] !== '--'; i += 2) {
    if (argv[i] === '--non-rust') {
      opts.nonRust = true;
      i--;
      continue;
    }
    if (!['--out', '--base', '--affected', '--rust-plan', '--approved-plan'].includes(argv[i]) || !argv[i + 1]) throw new Refusal(USAGE);
    if (argv[i] === '--affected') opts.affected.push(argv[i + 1]);
    else {
      const key = argv[i].slice(2);
      if (Object.hasOwn(opts, key) || argv[i + 1].startsWith('--')) throw new Refusal(USAGE);
      opts[key] = argv[i + 1];
    }
  }
  for (; i < argv.length; i++) {
    if (argv[i] === '--') opts.commands.push([]);
    else opts.commands.at(-1).push(argv[i]);
  }
  if (!opts.out || !opts.base || !opts.affected.length || !opts.commands.length || opts.commands.some((c) => !c.length)) throw new Refusal(USAGE);
  return opts;
}

// Only an earlier receipt may be replaced, so a stale pass cannot survive a refused run and no other file is lost.
function removeOldReceipt(out, cwd) {
  if (!fs.existsSync(out)) return;
  let old;
  try { old = JSON.parse(fs.readFileSync(out, 'utf8')); } catch { old = null; }
  if (![SCHEMA, LEGACY].includes(old?.schema)) throw new Refusal('--out names a file that is not a receipt; choose another');
  const tracked = [cwd, path.dirname(out)].some((directory) => spawnSync(
    'git', ['ls-files', '--error-unmatch', '--', out], { cwd: directory },
  ).status === 0);
  if (tracked) throw new Refusal('--out is a tracked file');
  fs.rmSync(out);
}

function readApproved(file, cwd) {
  const raw = JSON.parse(fs.readFileSync(path.resolve(cwd, file), 'utf8'));
  if (!/^[\w-]{8,128}$/.test(raw.run || '') || !SHA.test(raw.head || '')
    || typeof raw.worktree !== 'string' || !path.isAbsolute(raw.worktree)
    || !Array.isArray(raw.commands) || !raw.commands.length) throw new Refusal('invalid approved local validation plan');
  const commands = raw.commands.map(({ kind, command, routeDigest }) => {
    if (!Array.isArray(command) || !command.length || command.some((arg) => typeof arg !== 'string' || !arg)
      || !['non-rust', 'rust'].includes(kind) || (kind === 'rust' ? !/^[0-9a-f]{64}$/.test(routeDigest) : routeDigest !== undefined)) {
      throw new Refusal('invalid command classification or route digest in approved plan');
    }
    return kind === 'rust' ? { command, kind, routeDigest } : { command, kind };
  });
  return { run: raw.run, head: raw.head, worktree: raw.worktree, commands };
}

function canonicalDestination(out, cwd) {
  const absolute = path.resolve(cwd, out);
  try {
    if (!fs.lstatSync(absolute).isFile()) throw new Refusal('--out must name a regular file');
    return fs.realpathSync.native(absolute);
  } catch (error) {
    if (error.code === 'ENOENT') return absolute;
    throw error;
  }
}

function removeRequestedReceipt(argv, cwd) {
  const destinations = new Set();
  for (let index = 0; index < argv.length && argv[index] !== '--'; index += 2) {
    if (argv[index] === '--non-rust') index--;
    else if (argv[index] === '--out' && argv[index + 1] && !argv[index + 1].startsWith('--')) destinations.add(canonicalDestination(argv[index + 1], cwd));
  }
  if (destinations.size === 1) {
    const [only] = destinations;
    removeOldReceipt(only, cwd);
  }
}

function classifications(commands, cwd, approved, opts, nested) {
  return commands.map((command, index) => {
    if (rustBuild(command) || nested) return { command, kind: 'rust', routeDigest: rustRouteDigest(command, cwd, nested) };
    if (opts.nonRust || readOnlyCargo(command) || approved?.commands[index]?.kind === 'non-rust') return { command, kind: 'non-rust' };
    throw new Refusal('classify opaque commands as --non-rust after review or give their Rust child routes with --rust-plan');
  });
}

export function run(argv, cwd = process.cwd()) {
  removeRequestedReceipt(argv, cwd);
  const opts = parseRun(argv);
  if ([...opts.commands.flat(), ...opts.affected].some(personal)) {
    throw new Refusal('a command or --affected entry holds an absolute path, a username or a variable assignment; use repository-relative commands');
  }
  if (opts.commands.some(hidesExit)) {
    throw new Refusal('a command can hide an exit code; give one program with its arguments per --, without shells or operators');
  }
  const out = path.resolve(cwd, opts.out);

  const plan = opts['rust-plan'];
  if (plan && (opts.nonRust || opts.commands.length !== 1 || rustRoute(opts.commands[0]))) {
    throw new Refusal('--rust-plan needs one opaque launcher and cannot be combined with --non-rust');
  }
  const approved = opts['approved-plan'] ? readApproved(opts['approved-plan'], cwd) : null;
  const jobs = classifications(opts.commands, cwd, approved, opts, plan);
  if (!approved && jobs.some((job) => job.kind === 'rust')) throw new Refusal('Rust local evidence needs --approved-plan');
  const before = snapshot(cwd);
  if (approved && (approved.head !== before.commit || approved.worktree !== fs.realpathSync(cwd)
    || hash(approved.commands) !== hash(jobs))) throw new Refusal('the exact head, worktree or commands differ from the approved plan');
  if (before.status) throw new Refusal('the tree is dirty; commit first');
  const base = git(['rev-parse', '--verify', `${opts.base}^{commit}`], cwd);
  const folder = git(['rev-parse', '--show-prefix'], cwd).replace(/\/$/, '') || '.';
  if (personal(folder)) throw new Refusal('the working folder name holds a username');
  const receipt = {
    schema: SCHEMA,
    run: approved?.run ?? randomUUID(),
    ...(approved ? { approved: hash(approved) } : {}),
    commit: before.commit,
    tree: before.tree,
    base,
    folder,
    os: `${process.platform} ${os.release()}`,
    time: new Date().toISOString(),
    affected: opts.affected,
    commands: [],
  };
  for (const { command, kind, routeDigest } of jobs) {
    const started = Date.now();
    if (kind === 'rust') {
      const result = runRustJob(command, cwd, plan, routeDigest);
      if (result.exitCode === 0 && !validRustProof(result, command)) {
        throw new Refusal('Rust observations do not establish whole-job cache coverage');
      }
      const cache = { ...result, binding: cacheBinding(receipt, receipt.commands.length, command) };
      receipt.commands.push({ command, exitCode: result.exitCode, durationMs: Date.now() - started, kind: 'rust', cache });
    } else {
      const result = startCommand(testRunner(command) ? [process.execPath, ZERO_TESTS, ...command] : command, cwd);
      receipt.commands.push({ command, exitCode: result.status ?? -1, durationMs: Date.now() - started, kind: 'non-rust' });
    }
  }
  const after = snapshot(cwd);
  if (after.commit !== before.commit || after.tree !== before.tree || after.status) {
    throw new Refusal('the tree changed during the run; no receipt written');
  }
  receipt.digest = digest(receipt);
  fs.writeFileSync(out, JSON.stringify(receipt, null, 2) + '\n', { flag: 'wx' });
  return receipt.commands.every((c) => c.exitCode === 0) ? 0 : 1;
}

/** Why the receipt is not accepted for `head`, or null. */
export function reject(receipt, head, cwd = process.cwd(), expected, approved) {
  const text = (v) => typeof v === 'string' && v !== '';
  const complete = [SCHEMA, LEGACY].includes(receipt?.schema)
    && [receipt.commit, receipt.tree, receipt.base].every((v) => SHA.test(v))
    && text(receipt.folder) && text(receipt.os) && text(receipt.time) && text(receipt.digest)
    && Array.isArray(receipt.affected) && receipt.affected.length > 0 && receipt.affected.every(text)
    && Array.isArray(receipt.commands) && receipt.commands.length > 0
    && receipt.commands.every((c) => Array.isArray(c?.command) && c.command.length > 0 && c.command.every(text)
      && Number.isInteger(c.exitCode) && Number.isFinite(c.durationMs));
  if (!complete) return 'the receipt is incomplete';
  if (receipt.digest !== digest(receipt)) return 'the receipt was edited after it was written';
  if (receipt.commands.some((c) => c.exitCode !== 0)) return 'a command failed';
  if (receipt.commit !== head) return 'the receipt is for another commit';
  if (receipt.schema === LEGACY) {
    if (approved || expected !== 'non-rust' || receipt.commands.some((entry) => rustBuild(entry.command))) {
      return 'legacy receipts require independently classified non-Rust work';
    }
  } else {
    if (!text(receipt.run)) return 'the receipt is incomplete';
    if (receipt.commands.some((entry, index) => entry.kind === 'rust'
      ? !validRustProof(entry.cache, entry.command) || entry.cache.binding !== cacheBinding(receipt, index, entry.command)
      : entry.kind !== 'non-rust' || rustBuild(entry.command) || entry.cache !== undefined)) {
      return 'the receipt lacks whole-job cache evidence for a Rust command';
    }
    const rust = receipt.commands.some((entry) => entry.kind === 'rust');
    if (expected && (expected === 'rust') !== rust) return 'the receipt does not match the expected Rust classification';
    if (rust && !approved) return 'Rust local evidence needs the independently approved plan';
    if (approved || receipt.approved) {
      const jobs = receipt.commands.map(({ kind, command, cache }) => kind === 'rust'
        ? { command, kind, routeDigest: cache.routeDigest } : { command, kind });
      if (!approved || approved.head !== head || approved.run !== receipt.run || hash(approved) !== receipt.approved
        || hash(approved.commands) !== hash(jobs)) return 'the receipt differs from the approved run, worktree or command plan';
    }
  }
  if (receipt.tree !== git(['rev-parse', '--verify', `${head}^{tree}`], cwd)) return 'the tree does not match the commit';
  return null;
}

export function verify(argv, cwd = process.cwd()) {
  const [file, flag, head, ...extra] = argv;
  if (!file || flag !== '--head' || !SHA.test(head ?? '') || extra.length % 2) throw new Refusal(USAGE);
  const opts = Object.fromEntries(Array.from({ length: extra.length / 2 }, (_, index) => [extra[2 * index], extra[2 * index + 1]]));
  if (Object.keys(opts).length !== extra.length / 2
    || Object.keys(opts).some((key) => !['--expect', '--approved-plan'].includes(key))
    || (opts['--expect'] !== undefined && !['rust', 'non-rust'].includes(opts['--expect']))) throw new Refusal(USAGE);
  const approved = opts['--approved-plan'] ? readApproved(opts['--approved-plan'], cwd) : null;
  let receipt;
  try { receipt = JSON.parse(fs.readFileSync(path.resolve(cwd, file), 'utf8')); } catch { receipt = null; }
  const why = reject(receipt, head, cwd, opts['--expect'], approved);
  console.log(why ? `not accepted: ${why}` : `accepted: ${receipt.commands.length} command(s) passed on ${head}`);
  return why ? 1 : 0;
}

function main([mode, ...argv]) {
  try {
    if (mode === 'run') return run(argv);
    if (mode === 'verify') return verify(argv);
    if (mode === 'setting' && !argv.length) {
      const { value, source, problem } = mergeEvidence(process.env, process.cwd());
      console.log(`merge_evidence: ${value}${source === 'default' ? '' : ` (${source}${problem ? `, ${problem}` : ''})`}`);
      return 0;
    }
    throw new Refusal(USAGE);
  } catch (error) {
    console.error(`local-proof: ${error.message}`);
    return 2;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href) {
  process.exitCode = main(process.argv.slice(2));
}

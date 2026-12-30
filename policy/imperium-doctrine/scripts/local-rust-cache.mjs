#!/usr/bin/env node
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { executable, hasCodegenOption, installedCache, preflight, programName, rustFlagProblem, rustRoute, startCommand, cacheStats } from './local-rust-cache-config.mjs';
import { ranNoTests, WARNING } from './zero-tests.mjs';

const SESSION = 'DOCTRINE_RUST_CACHE_SESSION';
const GATE = 'DOCTRINE_RUST_CACHE_GATE';
const sha = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const cargoActions = new Set(['build', 'check', 'test', 'rustc', 'b', 'c', 't']);
const resultFile = (dir, index) => path.join(dir, String(index) + '.json');
const failed = (exitCode = 2) => ({ exitCode, compiled: 0, fresh: 0, verified: false });

const proofArtifactKinds = new Set(['link', 'metadata', 'asm', 'llvm-ir', 'llvm-bc', 'obj', 'mir']);

function rustcReportArgs(args) {
  const separator = args.indexOf('--');
  const end = separator < 0 ? args.length : separator;
  if (args.slice(0, end).some((arg) => /^--(?:color|error-format|json)(?:=|$)/.test(arg))) return null;
  return args.toSpliced(end, 0, '--error-format=json', '--json=artifacts');
}

function localExit(result) {
  return result.exitCode || (result.verified || result.localOnly ? 0 : 2);
}

function commandSupportsProof([program, ...args]) {
  if (programName(program) === 'rustc') {
    return args.some((arg) => arg.endsWith('.rs')) && rustcReportArgs(args) !== null
      && !rustFlagProblem(args) && !hasCodegenOption(args, 'linker')
      && !args.some((arg) => /^(?:--(?:extern|sysroot)(?:=|$)|-Z)/.test(arg));
  }
  if (programName(program) !== 'cargo') return false;
  const action = args[0]?.startsWith('+') ? 1 : 0;
  if (['build', 'b', 'check', 'c'].includes(args[action])) return true;
  if (!['test', 't'].includes(args[action])) return false;
  const end = args.indexOf('--');
  return args.slice(action + 1, end < 0 ? undefined : end).includes('--no-run');
}

function cargoArgs(args) {
  const start = args[0]?.startsWith('+') ? 1 : 0;
  if (!cargoActions.has(args[start])) throw Error('Cargo action is outside the observed Rust build commands');
  const stop = args.indexOf('--');
  return args.toSpliced(stop < 0 ? args.length : stop, 0, '-vv', '--message-format=json-render-diagnostics');
}

function logCargo(result) {
  // Cargo's verbose Running lines include environment values. Inspect them locally without forwarding them.
  const diagnostics = (result.stderr || '').split(/\r?\n/).filter((line) => !/^\s*Running\s/.test(line)).join('\n');
  if (diagnostics) process.stderr.write(diagnostics);
  let fresh = 0;
  let built = 0;
  let buildScript = false;
  let procMacro = false;
  for (const line of (result.stdout || '').split(/\r?\n/)) {
    let event;
    try { event = JSON.parse(line); } catch { /* ordinary test or command output */ }
    if (event?.reason === 'compiler-artifact' && typeof event.fresh === 'boolean') {
      if (Array.isArray(event.target?.kind) && event.target.kind.includes('proc-macro')) procMacro = true;
      if (event.fresh) fresh++;
      else built++;
    } else if (event?.reason === 'build-script-executed') {
      buildScript = true;
    } else if (!event?.reason && line) {
      console.log(line);
    }
  }
  return { fresh, built, buildScript, procMacro };
}

export function rustcCommands(stderr, cache) {
  const normalized = (value) => value.replaceAll('\\', '/').toLowerCase();
  const wrapper = normalized(cache);
  let compiled = 0;
  let uncovered = false;
  let doctests = false;
  let flagProblem = null;
  for (const line of stderr.split(/\r?\n/)) {
    if (!/^\s*Running\s/.test(line)) continue;
    if (/\brustdoc(?:\.exe)?["'\x60\s]/i.test(line) && /\s--test(?:\s|\x60|$)/.test(line)) doctests = true;
    const rustc = /\brustc(?:\.exe)?["'\x60\s]/i.exec(line);
    if (!rustc) continue;
    const commandArgs = line.slice(rustc.index + rustc[0].length).trimEnd().replace(/\x60$/, '');
    const tokens = commandArgs.match(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g) ?? [];
    const args = tokens.map((token) => token.replace(/^(["'])(.*)\1$/, '$2'));
    const problem = rustFlagProblem(args);
    if (problem) {
      flagProblem ??= problem;
      uncovered = true;
    } else if (args.includes('--crate-name')) {
      if (!normalized(line.slice(0, rustc.index)).includes(wrapper)) uncovered = true;
      else compiled++;
    }
  }
  return { compiled, uncovered, doctests, flagProblem };
}

function rustcArtifactExists(event, cwd) {
  if (!proofArtifactKinds.has(event.emit) || typeof event.artifact !== 'string' || !event.artifact) return false;
  try {
    return fs.statSync(path.resolve(cwd, event.artifact)).isFile();
  } catch {
    return false;
  }
}

function reportRustc(result, cwd) {
  if (result.stdout) process.stdout.write(result.stdout);
  let artifactEmitted = false;
  for (const line of (result.stderr || '').split(/\r?\n/)) {
    if (!line) continue;
    let event;
    try { event = JSON.parse(line); } catch { /* retain plain diagnostics */ }
    if (event?.$message_type === 'artifact') {
      if (rustcArtifactExists(event, cwd)) artifactEmitted = true;
    } else {
      const output = typeof event?.rendered === 'string' ? event.rendered : line;
      process.stderr.write(output.endsWith('\n') ? output : output + '\n');
    }
  }
  return artifactEmitted;
}

function runDirectRustc(command, compiler, cache, cwd, env) {
  const args = command.slice(1);
  const reportArgs = rustcReportArgs(args);
  const result = startCommand([cache, compiler, ...(reportArgs ?? args)], cwd, env, reportArgs ? ['inherit', 'pipe', 'pipe'] : 'inherit');
  const artifactEmitted = reportArgs ? reportRustc(result, cwd) : false;
  if (result.status !== 0) return failed(result.status ?? 1);
  const scope = artifactEmitted && commandSupportsProof(command) ? 'whole-job' : 'compiler-observations';
  return { exitCode: 0, compiled: artifactEmitted ? 1 : 0, fresh: 0, verified: artifactEmitted, localOnly: !artifactEmitted, artifactEmitted, scope };
}

function runRoute(command, cwd, env, cache) {
  preflight(cwd, command, env, cache);
  const projectEnv = { ...env, RUSTC_WRAPPER: cache, CARGO_INCREMENTAL: '0' };
  const [program, ...args] = command;
  const compiler = executable(program, cwd, projectEnv);
  if (!compiler) throw Error('the planned Rust command is unavailable');
  if (programName(program) === 'rustc') return runDirectRustc(command, compiler, cache, cwd, projectEnv);
  const result = startCommand([compiler, ...cargoArgs(args)], cwd, projectEnv, ['inherit', 'pipe', 'pipe']);
  const { fresh, built, buildScript, procMacro } = logCargo(result);
  if (result.status !== 0) return failed(result.status ?? 1);
  if (['test', 'nextest'].includes(args.find((a) => !/^[-+]/.test(a))) && ranNoTests('cargo', `${result.stdout}\n${result.stderr}`)) console.error(WARNING);
  const { compiled, uncovered, doctests, flagProblem } = rustcCommands(result.stderr || '', cache);
  if (flagProblem) console.error('Rust gate observed compiler invocation: ' + flagProblem);
  const verified = !uncovered && (fresh > 0 || built > 0) && compiled >= built;
  const scope = commandSupportsProof(command) && !buildScript && !procMacro && !doctests
    ? 'whole-job' : 'compiler-observations';
  return { exitCode: 0, compiled, fresh, verified, scope };
}

function planRoutes(file, cwd) {
  const raw = JSON.parse(fs.readFileSync(path.resolve(cwd, file), 'utf8'));
  if (!Array.isArray(raw) || !raw.length || raw.length > 128) throw Error('expected a nonempty Rust route plan');
  return raw.map(({ directory, command }) => {
    if (typeof directory !== 'string' || path.isAbsolute(directory) || !Array.isArray(command) || !command.length
      || command.some((arg) => typeof arg !== 'string' || !arg.length) || !rustRoute(command)) {
      throw Error('invalid command or worktree-relative directory in Rust route plan');
    }
    const childCwd = fs.realpathSync(path.resolve(cwd, directory));
    const relative = path.relative(cwd, childCwd);
    if (relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative)) {
      throw Error('a planned Rust route leaves the worktree');
    }
    return { cwd: childCwd, command };
  });
}

function approvedRoutes(command, cwd, plan) {
  const routes = plan ? planRoutes(plan, cwd) : null;
  if (!routes && !rustRoute(command)) throw Error('an opaque Rust launcher requires an explicit child route plan');
  const normalized = routes?.map((route) => [path.relative(cwd, route.cwd).split(path.sep).join('/') || '.', route.command]) ?? null;
  const routeDigest = createHash('sha256').update(JSON.stringify([command, normalized])).digest('hex');
  return { routes, routeDigest };
}

export function rustRouteDigest(command, directory, plan) {
  return approvedRoutes(command, fs.realpathSync(directory), plan).routeDigest;
}

function sameCommand(a, b) {
  return a.length === b.length && a.every((arg, index) => arg === b[index]);
}

function runNested(command, cwd, env, routes) {
  const session = fs.mkdtempSync(path.join(os.tmpdir(), 'doctrine-rust-cache-'));
  try {
    fs.writeFileSync(path.join(session, 'routes.json'), JSON.stringify(routes));
    fs.writeFileSync(path.join(session, 'cache'), env.RUSTC_WRAPPER);
    const job = startCommand(command, cwd, {
      ...env, [SESSION]: session, [GATE]: fs.realpathSync(fileURLToPath(import.meta.url)),
    });
    const evidence = routes.map((_, index) => {
      try { return JSON.parse(fs.readFileSync(resultFile(session, index), 'utf8')); } catch { return failed(); }
    });
    const childFailure = evidence.find((route) => route.exitCode !== 0 && route.ran);
    const planned = !fs.existsSync(path.join(session, 'unplanned'));
    return {
      exitCode: job.status || childFailure?.exitCode || (job.status === null ? 1 : 0),
      verified: planned && evidence.every((route) => route.verified),
      localOnly: planned && evidence.every((route) => route.verified || route.localOnly) && evidence.some((route) => route.localOnly),
      compiled: evidence.reduce((sum, route) => sum + route.compiled, 0),
      fresh: evidence.reduce((sum, route) => sum + route.fresh, 0),
    };
  } finally {
    fs.rmSync(session, { recursive: true, force: true });
  }
}

function runChild(command, cwd, env) {
  const session = env[SESSION];
  if (!session || !rustRoute(command)) throw Error('no parent Rust plan covers this child command');
  const routes = JSON.parse(fs.readFileSync(path.join(session, 'routes.json'), 'utf8'));
  const index = routes.findIndex((route, i) => route.cwd === cwd && sameCommand(route.command, command)
    && !fs.existsSync(resultFile(session, i)));
  if (index < 0) {
    fs.writeFileSync(path.join(session, 'unplanned'), '');
    throw Error('an unplanned or repeated Rust command was refused');
  }
  const resultPath = resultFile(session, index);
  fs.writeFileSync(resultPath, JSON.stringify({ ...failed(), ran: true }), { flag: 'wx' });
  const expected = fs.readFileSync(path.join(session, 'cache'), 'utf8');
  if (env.CARGO_INCREMENTAL !== '0' || env.RUSTC_WRAPPER !== expected) {
    throw Error('the launcher altered the Rust cache environment');
  }
  const result = runRoute(command, cwd, env, expected);
  fs.writeFileSync(resultPath, JSON.stringify({ ...result, ran: true }));
  return localExit(result);
}

export function runRustJob(command, directory, plan, expectedDigest) {
  const cwd = fs.realpathSync(directory);
  const env = process.env;
  const cache = installedCache(cwd, env);
  preflight(cwd, command, env, cache);
  const jobEnv = { ...env, RUSTC_WRAPPER: cache, CARGO_INCREMENTAL: '0' };
  const { routes, routeDigest } = approvedRoutes(command, cwd, plan);
  if (expectedDigest && routeDigest !== expectedDigest) throw Error('Rust route digest differs from the approved plan');
  for (const route of routes || []) preflight(route.cwd, route.command, env, cache);
  const before = cacheStats(cache, cwd, jobEnv);
  let result;
  try {
    result = routes ? runNested(command, cwd, jobEnv, routes) : runRoute(command, cwd, jobEnv, cache);
  } finally {
    const after = cacheStats(cache, cwd, jobEnv);
    console.error('sccache shared-daemon snapshots (aggregate): ' + JSON.stringify({ before, after }));
    if (result && (!before || !after)) result.verified = false;
  }
  const scope = routes ? 'declared-routes' : result.scope ?? 'compiler-observations';
  if (scope !== 'whole-job') {
    console.error('Rust gate diagnostic scope: ' + JSON.stringify({
      scope, routes: routes?.length ?? 1, compiled: result.compiled, fresh: result.fresh, verified: result.verified,
    }));
  }
  return { ...result, routes: routes?.length ?? 1, routeDigest, scope, effectiveFlagsChecked: result.verified === true };
}

export function validRustProof(result, command) {
  const count = (n) => Number.isSafeInteger(n) && n >= 0;
  return result?.exitCode === 0 && result.verified === true && count(result.compiled) && count(result.fresh)
    && count(result.routes) && result.routes > 0 && result.compiled + result.fresh >= result.routes
    && /^[0-9a-f]{64}$/.test(result.routeDigest)
    && result.effectiveFlagsChecked === true && result.scope === 'whole-job' && result.routes === 1 && commandSupportsProof(command)
    && (programName(command[0]) !== 'rustc' || result.artifactEmitted === true && result.compiled === 1);
}

function checkoutIdentity(cwd, opts) {
  const query = (args) => startCommand(['git', ...args], cwd, process.env, ['ignore', 'pipe', 'pipe']);
  const head = query(['rev-parse', 'HEAD']);
  const root = query(['rev-parse', '--show-toplevel']);
  const clean = query(['diff', '--quiet', 'HEAD', '--']);
  if (head.status !== 0 || head.stdout.trim() !== opts['--head'] || root.status !== 0
    || fs.realpathSync(root.stdout.trim()) !== opts['--worktree'] || clean.status !== 0) {
    throw Error('queue Rust job is outside the approved clean worktree or exact head');
  }
}

function queueAssignment(opts, cwd) {
  if (!opts['--job'] || !opts['--run'] || !opts['--command'] || !sha.test(opts['--head'] || '')
    || !/^[0-9a-f]{64}$/.test(opts['--route-digest'] || '') || !path.isAbsolute(opts['--worktree'] || '')
    || !path.isAbsolute(opts['--artifact'] || '') || fs.existsSync(opts['--artifact'])) {
    throw Error('queue Rust job requires its approved identity and a new artifact path');
  }
  checkoutIdentity(cwd, opts);
}

function main(argv) {
  const [mode, ...args] = argv;
  const separator = args.indexOf('--');
  if (separator < 0 || separator === args.length - 1) throw Error('usage: local-rust-cache.mjs run [--plan <file>] -- <program> <args>');
  const cwd = fs.realpathSync(process.cwd());
  const command = args.slice(separator + 1);
  if (mode === 'child' && separator === 0) return runChild(command, cwd, process.env);
  if (!['plan', 'run'].includes(mode)) throw Error('expected plan, run or child mode');
  const opts = Object.fromEntries(Array.from({ length: separator / 2 }, (_, i) => [args[2 * i], args[2 * i + 1]]));
  const queueKeys = ['--job', '--run', '--head', '--command', '--worktree', '--artifact', '--route-digest'];
  if (separator % 2 || Object.keys(opts).length !== separator / 2
    || Object.keys(opts).some((key) => key !== '--plan' && !queueKeys.includes(key))) {
    throw Error('invalid local Rust cache options');
  }
  const queued = queueKeys.some((key) => Object.hasOwn(opts, key));
  if (mode === 'plan') {
    if (queued) throw Error('plan mode only takes an optional child route file and the exact command');
    console.log(rustRouteDigest(command, cwd, opts['--plan']));
    return 0;
  }
  if (queued) queueAssignment(opts, cwd);
  const result = runRustJob(command, cwd, opts['--plan'], opts['--route-digest']);
  if (queued) {
    checkoutIdentity(cwd, opts);
    fs.writeFileSync(opts['--artifact'], JSON.stringify({
      schema: 'doctrine-rust-job/3', job: opts['--job'], run: opts['--run'],
      head: opts['--head'], worktree: opts['--worktree'], artifact: opts['--artifact'],
      command: opts['--command'], argv: command, ...result,
    }) + '\n', { flag: 'wx' });
  }
  return localExit(result);
}

if (process.argv[1] && import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error('local-rust-cache: ' + error.message);
    process.exitCode = 2;
  }
}

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const names = ['RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WRAPPER'];
const workspaceNames = ['RUSTC_WORKSPACE_WRAPPER', 'CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER'];

export const programName = (file) => path.basename(file).toLowerCase().replace(/\.exe$/, '');
export const rustRoute = ([file]) => /^(cargo|rustc)$/.test(programName(file));

export function executable(file, cwd, env) {
  const name = process.platform === 'win32' && !path.extname(file) ? file + '.exe' : file;
  const directories = file === path.basename(file) ? (env.PATH || env.Path || '').split(path.delimiter).filter(Boolean) : [cwd];
  for (const directory of directories) {
    const candidate = path.resolve(cwd, directory.replace(/^"|"$/g, ''), name);
    try {
      fs.accessSync(candidate, fs.constants.X_OK);
      if (fs.statSync(candidate).isFile()) return fs.realpathSync(candidate);
    } catch { /* try the next PATH entry */ }
  }
  return null;
}

const sameFile = (left, right) => process.platform === 'win32'
  ? left?.toLowerCase() === right.toLowerCase() : left === right;

function checkWrapper(value, directory, env, cache, workspace) {
  if (value === '') return;
  if (workspace || !sameFile(executable(value, directory, env), cache)) {
    throw Error('a conflicting Cargo wrapper is configured');
  }
}

function cargoConfigFiles(cwd, env) {
  const directories = new Set([path.resolve(cwd, env.CARGO_HOME || path.join(os.homedir(), '.cargo'))]);
  for (let directory = cwd; ; directory = path.dirname(directory)) {
    directories.add(path.join(directory, '.cargo'));
    if (directory === path.dirname(directory)) break;
  }
  return [...directories].flatMap((directory) => ['config', 'config.toml'].map((file) => path.join(directory, file)));
}

function checkConfig(file, env, cache) {
  if (!fs.existsSync(file)) return;
  const config = fs.readFileSync(file, 'utf8');
  // Be conservative with wrapper declarations. Unsupported syntax cannot establish equivalence.
  for (const line of config.split(/\r?\n/)) {
    if (/^\s*#/.test(line) || !/rustc-(?:workspace-)?wrapper/.test(line)) continue;
    const entry = /^\s*(?:build\.)?["']?(rustc-(?:workspace-)?wrapper)["']?\s*=\s*(?:"([^"\\]*)"|'([^']*)')\s*(?:#.*)?$/.exec(line);
    if (!entry) throw Error('an unsupported Cargo wrapper configuration prevents verification');
    checkWrapper(entry[2] ?? entry[3], path.dirname(path.dirname(file)), env, cache, entry[1].includes('workspace'));
  }
}

function codegenValue(arg, next) {
  if (arg === '-C' || arg === '--codegen') return next;
  if (arg.startsWith('-C')) return arg.slice(2);
  if (arg.startsWith('--codegen=')) return arg.slice('--codegen='.length);
  return undefined;
}

export function hasCodegenOption(args, key) {
  return args.some((arg, index) => codegenValue(arg, args[index + 1])?.trimStart().split('=', 1)[0] === key);
}

export function rustFlagProblem(args) {
  if (args.some((arg) => arg.startsWith('@'))) return 'a Rust response file prevents verification';
  if (hasCodegenOption(args, 'incremental')) return 'an incremental compiler flag prevents verification';
  return null;
}

function cargoRustFlags(env) {
  if (env.CARGO_ENCODED_RUSTFLAGS !== undefined) return env.CARGO_ENCODED_RUSTFLAGS.split('\x1f');
  return (env.RUSTFLAGS ?? env.CARGO_BUILD_RUSTFLAGS ?? '').split(/\s+/).filter(Boolean);
}

export function preflightRustFlags(command, env) {
  const [program, ...args] = command;
  const name = programName(program);
  const separator = args.indexOf('--');
  if (name === 'cargo') {
    const cargoArgs = separator < 0 ? args : args.slice(0, separator);
    if (cargoArgs.some((arg) => /^(?:-C.*|--config(?:=|$)|--message-format(?:=|$))/.test(arg))) {
      throw Error('Cargo working-directory, configuration or message-format overrides prevent verification');
    }
    const action = cargoArgs[0]?.startsWith('+') ? 1 : 0;
    const forwarded = separator >= 0 && cargoArgs[action] === 'rustc' ? args.slice(separator + 1) : [];
    const problem = rustFlagProblem(cargoRustFlags(env)) ?? rustFlagProblem(forwarded);
    if (problem) throw Error(problem);
  }
  if (name === 'rustc') {
    const problem = rustFlagProblem(args);
    if (problem) throw Error(problem);
  }
}

export function preflight(cwd, command, env, cache) {
  preflightRustFlags(command, env);
  for (const name of names) checkWrapper(env[name] || '', cwd, env, cache, false);
  for (const name of workspaceNames) checkWrapper(env[name] || '', cwd, env, cache, true);
  for (const file of cargoConfigFiles(cwd, env)) checkConfig(file, env, cache);

}

export function installedCache(cwd, env) {
  const cache = executable('sccache', cwd, env);
  if (!cache || spawnSync(cache, ['--version'], { cwd, env, stdio: 'ignore' }).status !== 0) {
    throw Error('installed sccache is missing or unusable in the job environment');
  }
  return cache;
}

export function cacheStats(cache, cwd, env) {
  const result = spawnSync(cache, ['--show-stats'], { cwd, env, encoding: 'utf8' });
  if (result.status !== 0) return null;
  const count = (name) => {
    const match = new RegExp('^' + name + '\\s+(\\d+)\\s*$', 'im').exec(result.stdout);
    return match ? Number(match[1]) : null;
  };
  const stats = {
    requests: count('Compile requests'),
    hits: count('Cache hits'),
    misses: count('Cache misses'),
    nonCacheable: count('Non-cacheable calls'),
  };
  if (Object.values(stats).some((value) => !Number.isSafeInteger(value))) return null;
  return stats;
}

export function startCommand([program, ...args], cwd, env = process.env, stdio = 'inherit') {
  const npm = process.platform === 'win32' && /^(npm|npx)$/.exec(program)?.[1];
  const argv = npm ? [path.join(path.dirname(process.execPath), 'node_modules/npm/bin', npm + '-cli.js'), ...args] : args;
  return spawnSync(npm ? process.execPath : program, argv, {
    cwd, env, stdio, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024,
  });
}

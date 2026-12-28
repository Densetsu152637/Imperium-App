#!/usr/bin/env node
// Host registry and pack builder (DCT-XHOST). Reads hosts/<id>/host.json.
//   node scripts/hosts/host-build.mjs --list                          print one line per host
//   node scripts/hosts/host-build.mjs --check                         validate every host against hosts/host.schema.json; exit 1 on any error
//   node scripts/hosts/host-build.mjs --build [--host <id>] [--out <dir>] [--tiers <file>]   build one package per host (all hosts by default) into <out>/<id>;
//                                                                  --tiers is the user's tier override file (agent model for Codex and Antigravity, effort for Codex)
//   node scripts/hosts/host-build.mjs --verify <dir>                  check a built package against its generated.lock, or an installed target against its .doctrine-install.json
//   --root <dir>  repository root (defaults to this checkout), used by the tests
import { existsSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { tierProblemsFor } from './adapters/index.mjs';
import { lintPackages } from './lib/lint.mjs';
import { MANIFEST_NAME, verifyInstall } from './lib/install.mjs';
import { LOCK_NAME, buildPackage, verifyLock } from './lib/pack.mjs';
import { DEFAULT_ROOT, loadRegistry } from './lib/registry.mjs';
import { isMain } from '../hooks/lib/hook-io.mjs';

const flag = (argv, name) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : undefined; };

/** Run the tool; returns { code, out } so tests need no process spawn. */
export function run(argv) {
  const root = flag(argv, '--root') ? resolve(flag(argv, '--root')) : DEFAULT_ROOT;
  const { hosts, errors } = loadRegistry(root);
  if (argv.includes('--list')) {
    return { code: 0, out: hosts.map((h) => `${h.id}\t${h.lane}\t${h.status}\t${h.name}`).join('\n') + '\n' };
  }
  if (argv.includes('--check')) {
    if (errors.length) return { code: 1, out: errors.map((e) => `error: ${e}`).join('\n') + '\n' };
    return { code: 0, out: `ok: ${hosts.length} hosts valid\n` };
  }
  if (argv.includes('--lint') || argv.includes('--build')) {
    if (errors.length) return { code: 1, out: errors.map((e) => `error: ${e}`).join('\n') + '\n' };
    const only = flag(argv, '--host');
    const chosen = only ? hosts.filter((h) => h.id === only) : hosts;
    if (!chosen.length) return { code: 2, out: `error: no host "${only}"\n` };
    if (argv.includes('--lint')) {
      const dir = flag(argv, '--pack-dir');
      if (argv.includes('--pack-dir') && !dir) return { code: 2, out: 'usage: --lint --pack-dir <dir>\n' };
      if (!chosen.some((h) => h.entry.mode !== 'plugin')) return { code: 2, out: 'lint requires a non-Claude host\n' };
      try {
        const issues = lintPackages(chosen, root, dir);
        return issues.length ? { code: 1, out: issues.join('\n') + '\n' } : { code: 0, out: 'ok: portable instructions\n' };
      } catch (error) {
        return { code: 1, out: `error: ${error.message}\n` };
      }
    }
    const out = resolve(flag(argv, '--out') ?? 'dist/hosts');
    let tiers = null;
    try { if (flag(argv, '--tiers')) tiers = JSON.parse(readFileSync(resolve(flag(argv, '--tiers')), 'utf8')); } catch (e) { return { code: 1, out: `error: ${flag(argv, '--tiers')}: ${e.message}\n` }; }
    const bad = chosen.flatMap((h) => tierProblemsFor(h, tiers).map((p) => `${h.id}: ${p}`));
    if (bad.length) return { code: 1, out: `error: ${flag(argv, '--tiers')}: ${bad.join('; ')}\n` };
    const lines = [];
    for (const host of chosen) {
      const { dir, lock } = buildPackage(host, { root, out, tiers });
      lines.push(`${host.id}\t${Object.keys(lock.files).length} files\t${lock.rewritten} links rewritten\t${lock.unlinked.length} unlinked\t${dir}`);
      for (const m of lock.missingInclude) lines.push(`note: ${host.id}: include "${m}" matched no file`);
    }
    return { code: 0, out: `${lines.join('\n')}\n` };
  }
  if (argv.includes('--verify')) {
    const dir = flag(argv, '--verify');
    if (!dir) return { code: 2, out: 'usage: --verify <dir>\n' };
    // A built package carries generated.lock; an installed target carries the manifest the installer wrote in its place.
    const abs = resolve(dir);
    const installed = !existsSync(resolve(abs, LOCK_NAME)) && existsSync(resolve(abs, MANIFEST_NAME));
    const problems = installed ? verifyInstall(abs) : verifyLock(abs);
    return problems.length ? { code: 1, out: problems.map((p) => `error: ${p}`).join('\n') + '\n' } : { code: 0, out: `ok: ${dir} matches its ${installed ? MANIFEST_NAME : LOCK_NAME}\n` };
  }
  return { code: 2, out: 'usage: host-build.mjs --list | --check | --lint [--pack-dir <dir>] | --build [--host <id>] [--out <dir>] [--tiers <file>] | --verify <dir> [--root <dir>]\n' };
}

if (isMain(import.meta.url)) {
  const { code, out } = run(process.argv.slice(2));
  process.stdout.write(out);
  process.exitCode = code;
}

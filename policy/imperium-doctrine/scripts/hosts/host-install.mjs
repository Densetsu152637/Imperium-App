#!/usr/bin/env node
// Host installer (DCT-XHOST/XH13): install a package built by host-build.mjs into a local directory. Local only, no network.
//   node scripts/hosts/host-install.mjs --pack <dir> --target <dir> [--host <id>] [--overwrite] [--dry-run]
// Exit 0 installed or nothing to do, 1 refused (nothing written), 2 usage.
import { resolve } from 'node:path';
import { InstallRefusal, install } from './lib/install.mjs';
import { isMain } from '../hooks/lib/hook-io.mjs';

const flag = (argv, name) => { const i = argv.indexOf(name); return i >= 0 && i + 1 < argv.length && !argv[i + 1].startsWith('--') ? argv[i + 1] : null; };

/** Run the installer against `argv`; returns { code, out } without touching the process. */
export function run(argv) {
  const pack = flag(argv, '--pack');
  const target = flag(argv, '--target');
  if (!pack || !target) return { code: 2, out: 'usage: host-install.mjs --pack <dir> --target <dir> [--host <id>] [--overwrite] [--dry-run]\n' };
  try {
    const r = install(resolve(pack), resolve(target), { overwrite: argv.includes('--overwrite'), dryRun: argv.includes('--dry-run'), host: flag(argv, '--host') ?? undefined });
    const head = r.dryRun ? 'dry run' : 'installed';
    const lines = [`${head}: ${r.host}: ${r.written.length} written, ${r.unchanged.length} unchanged, ${r.backedUp.length} backed up`];
    if (r.backupDir) lines.push(`backups: ${r.backupDir}`);
    if (r.inventory) lines.push(`install inventory: ${JSON.stringify(r.inventory)}`);
    return { code: 0, out: `${lines.join('\n')}\n` };
  } catch (err) {
    // Fail closed: any error, expected or not, is a refusal with nothing more written.
    return { code: 1, out: `error: ${err instanceof InstallRefusal ? err.message : `install failed: ${err.message}`}\n` };
  }
}

if (isMain(import.meta.url)) {
  const { code, out } = run(process.argv.slice(2));
  process.stdout.write(out);
  process.exitCode = code;
}

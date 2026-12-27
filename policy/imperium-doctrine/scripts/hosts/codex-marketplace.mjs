// Local marketplace preparation is independent of user setup. Codex alone owns registration and its plugin cache.
import { cpSync, lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { safeSegments } from './lib/install.mjs';
import { LOCK_NAME, verifyLock } from './lib/pack.mjs';
import { migrate, rollback, checkPath } from './lib/codex-home.mjs';
import { isMain } from '../hooks/lib/hook-io.mjs';

const catalog = {
  name: 'imperium-local',
  interface: { displayName: 'Imperium' },
  plugins: [{
    name: 'doctrine',
    source: { source: 'local', path: './plugins/codex' },
    policy: { installation: 'AVAILABLE', authentication: 'ON_INSTALL' },
    category: 'Productivity',
  }],
};
const catalogPath = '.agents/plugins/marketplace.json';
const catalogText = JSON.stringify(catalog, null, 2) + '\n';
const pluginPath = 'plugins/codex';
const read = (path) => readFileSync(path, 'utf8');

async function verifiedPack(dir) {
  const raw = read(await checkPath(dir, LOCK_NAME));
  const lock = JSON.parse(raw);
  if (lock.schema !== 'doctrine-pack/1' || lock.host !== 'codex' || lock.missingInclude?.length ||
      !lock.files?.['AGENTS.md'] || !lock.files['.codex-plugin/plugin.json']) {
    throw new Error('Expected a complete Codex pack');
  }
  for (const path of Object.keys(lock.files)) {
    safeSegments(path);
    await checkPath(dir, path);
  }
  const problems = verifyLock(dir);
  if (problems.length) throw new Error(problems.join('\n'));
  const plugin = JSON.parse(read(join(dir, '.codex-plugin/plugin.json')));
  if (plugin.name !== 'doctrine' || plugin.skills !== './skills/' || !/^\d+\.\d+\.\d+[-+.\w]*$/.test(plugin.version)) {
    throw new Error('Unexpected Doctrine plugin manifest');
  }
  return { dir, raw, files: Object.keys(lock.files), version: plugin.version };
}

async function prepare({ pack, market, apply }) {
  const source = await verifiedPack(realpathSync(pack));
  if (lstatSync(market, { throwIfNoEntry: false })) throw new Error('Choose a new marketplace directory');
  if (apply) {
    mkdirSync(dirname(market), { recursive: true });
    mkdirSync(market);
    const plugin = join(market, pluginPath);
    cpSync(source.dir, plugin, { recursive: true, force: false, errorOnExist: true });
    const copy = await verifiedPack(plugin);
    if (copy.raw !== source.raw) throw new Error('Pack changed during copy');
    const file = join(market, catalogPath);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, catalogText, { flag: 'wx' });
  }
  return { market, version: source.version };
}

async function setup({ market, home, apply }) {
  const base = realpathSync(market);
  if (read(await checkPath(base, catalogPath)) !== catalogText) throw new Error('Unexpected marketplace catalog');
  const pack = await verifiedPack(await checkPath(base, pluginPath));
  if (apply) {
    const config = read(await checkPath(home, '.codex/config.toml'));
    if (!/^\[plugins\."doctrine@imperium-local"\]\s+enabled\s*=\s*true\s*$/m.test(config)) {
      throw new Error('Enable doctrine@imperium-local in this Codex home first');
    }
    const cache = await checkPath(home, '.codex/plugins/cache/imperium-local/doctrine/' + pack.version);
    if ((await verifiedPack(cache)).raw !== pack.raw) throw new Error('Installed plugin differs from the marketplace');
  }
  return migrate({ home, pack, apply });
}

async function execute(args) {
  const string = { type: 'string' };
  const { values } = parseArgs({ args, options: {
    pack: string, market: string, home: string, rollback: string, apply: { type: 'boolean' }, 'dry-run': { type: 'boolean' },
  } });
  const { pack, market, home, rollback: id, apply = false } = values;
  if (apply && values['dry-run']) throw new Error('Choose --apply or --dry-run');
  if (Object.values(values).some((v) => typeof v === 'string' && (!v.trim() || v.startsWith('--')))) {
    throw new Error('Expected a path or backup ID');
  }
  if (pack && market && !home && !id) return prepare({ pack, market: resolve(market), apply });
  if (home && market && !pack && !id) return setup({ market, home: realpathSync(home), apply });
  if (home && id && !market && !pack) return rollback({ home: realpathSync(home), id, apply });
  throw new Error('Use --pack DIR --market DIR, --market DIR --home PROFILE or --home PROFILE --rollback ID [--apply]');
}

/** Run the local marketplace CLI with argument strings. Returns exit code and output, including any refusal. */
export async function run(args) {
  try {
    const result = await execute(args);
    return { code: 0, out: JSON.stringify({ dryRun: !args.includes('--apply'), ...result }, null, 2) + '\n' };
  } catch (error) {
    return { code: 1, out: 'error: ' + error.message + '\n' };
  }
}

if (isMain(import.meta.url)) {
  const { code, out } = await run(process.argv.slice(2));
  process.stdout.write(out);
  process.exitCode = code;
}

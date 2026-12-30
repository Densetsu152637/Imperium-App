// One notice per session when a newer Doctrine is installed than the one this session loaded. Local files only, no
// network. The install lookup is also what scripts/refresh.mjs uses; it lives here because every package ships this
// folder. Silent when the loaded version is the newest, when either version is unknown, and after the first notice.
import fs, { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path, { join, resolve } from 'node:path';
import { dataDir } from './data-dir.mjs';
import { pluginRoot, safeSegment, str } from './hook-io.mjs';

export const PLUGIN_KEY = 'doctrine@imperium-doctrine';

export const readJson = (path) => {
  try {
    return JSON.parse(readFileSync(path, 'utf8'));
  } catch {
    return null;
  }
};

/** The config folder: CLAUDE_CONFIG_DIR, else ~/.claude. */
export function configDir(env = process.env) {
  const dir = typeof env.CLAUDE_CONFIG_DIR === 'string' && env.CLAUDE_CONFIG_DIR.trim();
  return dir ? resolve(dir) : join(homedir(), '.claude');
}

// Numeric versions sort by their padded parts; a non-numeric version (e.g. "unknown" or a SHA) ranks last.
const versionKey = (v) => (/^\d/.test(String(v ?? ''))
  ? `1.${String(v).split(/[.+-]/).map((p) => (/^\d+$/.test(p) ? p.padStart(8, '0') : p)).join('.')}`
  : '0');
export const samePath = (a, b) => resolve(a).toLowerCase() === resolve(b).toLowerCase();
const within = (dir, root) => {
  const d = resolve(dir).toLowerCase();
  const r = resolve(root).toLowerCase();
  return d === r || d.startsWith(r.endsWith('\\') || r.endsWith('/') ? r : `${r}${process.platform === 'win32' ? '\\' : '/'}`);
};

const [PLUGIN_NAME, MARKETPLACE_NAME] = PLUGIN_KEY.split('@');

/**
 * The folder Claude Code reads in place for a `directory` marketplace with a relative plugin source, as
 * { installPath, version }, or null for every other marketplace.
 */
function directoryPlugin(config) {
  const marketplace = readJson(join(config, 'plugins', 'known_marketplaces.json'))?.[MARKETPLACE_NAME]?.source;
  if (marketplace?.source !== 'directory' || typeof marketplace.path !== 'string') return null;
  const plugins = readJson(join(marketplace.path, '.claude-plugin', 'marketplace.json'))?.plugins;
  const source = Array.isArray(plugins) ? plugins.find((p) => p?.name === PLUGIN_NAME)?.source : null;
  if (typeof source !== 'string') return null;
  const installPath = resolve(marketplace.path, source);
  const manifest = readJson(join(installPath, '.claude-plugin', 'plugin.json'));
  return manifest ? { installPath, version: String(manifest.version ?? 'unknown') } : null;
}

/**
 * { installPath, version } of the installed Doctrine plugin the host would use in `cwd`, or null:
 * a project-scope install whose projectPath contains cwd wins, then user scope, and within a
 * tier the highest version (then the newest lastUpdated). Entries whose folder is gone are skipped,
 * unless a directory marketplace supplies the folder.
 */
export function installedDoctrine(config, cwd = process.cwd()) {
  const installed = readJson(join(config, 'plugins', 'installed_plugins.json'));
  const entries = installed?.plugins?.[PLUGIN_KEY] ?? installed?.[PLUGIN_KEY];
  const local = directoryPlugin(config);
  const list = (Array.isArray(entries) ? entries : entries ? [entries] : []).filter(
    (e) => e && typeof e.installPath === 'string' && (local || existsSync(e.installPath)),
  );
  const tier = (e) => (e.scope === 'project' || e.scope === 'local' ? (e.projectPath && within(cwd, e.projectPath) ? 0 : 9) : e.scope === 'user' || !e.scope ? 1 : 2);
  const usable = list.filter((e) => tier(e) < 9);
  usable.sort((a, b) => tier(a) - tier(b)
    || versionKey(b.version).localeCompare(versionKey(a.version))
    || String(b.lastUpdated ?? '').localeCompare(String(a.lastUpdated ?? '')));
  const entry = usable[0];
  return entry ? local ?? { installPath: entry.installPath, version: String(entry.version ?? 'unknown') } : null;
}

const parts = (v) => (/^\d+(\.\d+)*$/.test(v) ? v.split('.').map(Number) : null);

/** True when numeric version `a` is older than `b`. */
export function older(a, b) {
  const [x, y] = [parts(a), parts(b)];
  if (!x || !y) return false;
  for (let i = 0; i < Math.max(x.length, y.length); i += 1) {
    if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) < (y[i] ?? 0);
  }
  return false;
}

/** The notice line for this prompt, or '' (the ordinary case). */
export function versionNotice(input, env = process.env) {
  try {
    const session = str(input.session_id);
    if (!session) return '';
    const loaded = String(JSON.parse(fs.readFileSync(path.join(pluginRoot(env), '.claude-plugin', 'plugin.json'), 'utf8')).version);
    const newest = installedDoctrine(configDir(env), str(input.cwd) || process.cwd())?.version;
    if (!newest || !older(loaded, newest)) return '';
    const mark = path.join(dataDir(env), 'version-notice', safeSegment(session));
    fs.mkdirSync(path.dirname(mark), { recursive: true });
    fs.writeFileSync(mark, newest, { flag: 'wx' });
    return `Doctrine ${loaded} is loaded and ${newest} is installed: run /doctrine:refresh to load it.`;
  } catch {
    return '';
  }
}

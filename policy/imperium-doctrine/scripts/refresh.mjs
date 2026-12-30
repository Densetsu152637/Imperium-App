#!/usr/bin/env node
// Prints the newest installed Doctrine's session-start context (persona, root workflow,
// instructions note, skills index) so a running session can take it in after a plugin update,
// without a restart. Used by /doctrine:refresh.
//
//   node scripts/refresh.mjs [session-id]
//
// The newest install comes from <config>/plugins/installed_plugins.json, not from this file's own
// plugin root: a session keeps the root it started with, so this script may be an older copy. A
// marketplace added from a local directory is read in place, so there that directory wins over the
// cached copy that installed_plugins.json names.
// Options (workflowDir, personality) come from <config>/settings.json, as the host would pass them.
// The loader runs as a `resume`, which resets the intake gate: root reads the delegation default
// again before editing, as after any context change.

import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { isMain } from './hooks/lib/hook-io.mjs';
import { PLUGIN_KEY, configDir, installedDoctrine, readJson, samePath } from './hooks/lib/version-notice.mjs';

export { PLUGIN_KEY, configDir, installedDoctrine };

/** The data folder the hooks use: CLAUDE_PLUGIN_DATA, else <config>/plugins/data/doctrine-imperium-doctrine. */
export function pluginData(config, env = process.env) {
  const set = typeof env.CLAUDE_PLUGIN_DATA === 'string' && env.CLAUDE_PLUGIN_DATA.trim();
  return set ? resolve(set) : join(config, 'plugins', 'data', 'doctrine-imperium-doctrine');
}

/** The plugin's options from settings.json, as CLAUDE_PLUGIN_OPTION_* variables. */
export function optionEnv(config) {
  const options = readJson(join(config, 'settings.json'))?.pluginConfigs?.[PLUGIN_KEY]?.options ?? {};
  const out = {};
  for (const [key, value] of Object.entries(options)) {
    if (typeof value === 'string') out[`CLAUDE_PLUGIN_OPTION_${key.toUpperCase()}`] = value;
  }
  return out;
}

/** Rebuild the Doctrine startup text from the newest installed plugin for a session id. Returns the text to inject, or a message naming why nothing was loaded. */
export async function refresh(sessionId, env = process.env) {
  const config = configDir(env);
  const doctrine = installedDoctrine(config);
  if (!doctrine) {
    return `Doctrine refresh: no installed ${PLUGIN_KEY} found in ${join(config, 'plugins', 'installed_plugins.json')}. Nothing loaded.`;
  }
  const data = pluginData(config, env);
  const loaderEnv = { ...env, ...optionEnv(config), CLAUDE_PLUGIN_ROOT: doctrine.installPath, CLAUDE_PLUGIN_DATA: data };
  const id = typeof sessionId === 'string' && sessionId.trim() && !sessionId.includes('${') ? sessionId.trim() : '';
  let text;
  try {
    const loader = await import(pathToFileURL(join(doctrine.installPath, 'scripts', 'hooks', 'session-start.mjs')).href);
    const out = loader.handle({ hook_event_name: 'SessionStart', source: 'resume', session_id: id }, loaderEnv);
    text = out?.hookSpecificOutput?.additionalContext ?? '';
  } catch (err) {
    return `Doctrine refresh: the loader of ${doctrine.version} at ${doctrine.installPath} failed (${err?.message ?? err}). Nothing loaded; restart the session instead.`;
  }
  const marker = id ? join(data, 'state', id.replace(/[^A-Za-z0-9._-]/g, '_').slice(0, 120), 'intake-done') : '';
  const intake = !id
    ? 'Intake was not reset (no session id); read the delegation default again before editing anyway.'
    : existsSync(marker)
      ? `Intake could not be reset (${marker} remains); read the delegation default again before editing anyway.`
      : 'Intake is reset: read the delegation default again before editing.';
  const started = typeof env.CLAUDE_PLUGIN_ROOT === 'string' ? env.CLAUDE_PLUGIN_ROOT : '';
  const head = [
    `Doctrine refreshed to ${doctrine.version} from ${doctrine.installPath}.`,
    'This text supersedes every earlier Doctrine workflow, skills index and persona text in this conversation; reread any owner section you hold from before.',
    intake,
    'Until the session restarts, hooks and agent definitions stay the version the session started with, and the Skill tool may serve that version:',
    `for a Doctrine skill, Read ${join(doctrine.installPath, 'skills', '<name>', 'SKILL.md')} (and the files it links) instead of the Skill tool.`,
    started && !samePath(started, doctrine.installPath) ? `This session started with ${started}.` : '',
  ].filter(Boolean);
  return `${head.join('\n')}\n\n${text}`.trim();
}

if (isMain(import.meta.url)) {
  process.stdout.write(`${await refresh(process.argv[2])}\n`);
}

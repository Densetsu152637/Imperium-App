// Rule 10 of the docs checker: startup text budgets for root (measured by running the SessionStart hook) and leaves.
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { CONFIG } from './config.mjs';
import { toPosix } from './files.mjs';
import { section } from './markdown.mjs';
import { claudeLeafControls } from '../hooks/subagent-start.mjs';

/**
 * Root startup: the four SessionStart parts with the largest personality, plus CLAUDE.md and AGENTS.md. The
 * instructions part is measured for a user CLAUDE.md that does not import the workflow (its longest form), and the
 * checkout path in the hook output counts as CONFIG.budgetRootDir.
 * @returns {Promise<{ total: number, personality: string | null }>}
 */
async function rootStartup(root, files, chars) {
  const mod = await import(pathToFileURL(join(root, CONFIG.sessionStartHook)).href);
  const base = {
    CLAUDE_PLUGIN_ROOT: root,
    CLAUDE_PLUGIN_DATA: CONFIG.budgetDataDir,
    CLAUDE_CONFIG_DIR: join(root, '.check-docs-no-user-config'),
  };
  const input = { hook_event_name: 'SessionStart', source: 'startup' };
  // The hook names the checkout path; count it as the fixed install path instead.
  const here = toPosix(root).replace(/\/+$/, '');
  const part = (part, env) => (mod.handle(input, env, { part })?.hookSpecificOutput?.additionalContext ?? '')
    .split(here).join(CONFIG.budgetRootDir).length;
  const fixed = part('workflow', base) + part('instructions', base) + part('skills', base) + chars('CLAUDE.md') + chars('AGENTS.md');
  const names = files
    .filter((f) => f.startsWith(`${CONFIG.personalitiesDir}/`) && /^[a-z0-9_]+\.md$/.test(f.slice(CONFIG.personalitiesDir.length + 1)))
    .map((f) => f.slice(CONFIG.personalitiesDir.length + 1));
  let best = { total: fixed + part('persona', base), personality: null };
  for (const n of names) {
    const total = fixed + part('persona', { ...base, CLAUDE_PLUGIN_OPTION_PERSONALITY: n });
    if (total > best.total) best = { total, personality: n };
  }
  return best;
}

/** Leaf startup: entrances, the largest agent or profile body and the compact result schema, against its budget. */
function checkLeafStartup(repo, chars, largestAgentBody) {
  if (!repo.has(CONFIG.leafEntrance)) return;
  let largestBody = largestAgentBody;
  for (const f of repo.files) if (/^profiles\/AGENTS\.[^/]+\.md$/.test(f)) largestBody = Math.max(largestBody, repo.read(f).length);
  const compact = repo.has(CONFIG.resultTemplate) ? section(repo.read(CONFIG.resultTemplate), CONFIG.resultCompactHeading) : null;
  const core = chars('AGENTS.md');
  const leafBody = chars(CONFIG.leafEntrance) + largestBody + (compact?.lines.join('\n').length ?? 0);
  const leaf = chars('CLAUDE.md') + core + leafBody + claudeLeafControls(repo.root).length;
  const imperium = CONFIG.lanes.floorEntry;
  if (repo.has(imperium)) {
    const floor = core + chars(imperium);
    const startup = floor + leafBody;
    repo.size?.('Imperium floor', floor, CONFIG.budgets.imperiumFloor);
    repo.size?.('Imperium leaf startup', startup, CONFIG.budgets.imperiumLeafStartup);
    if (floor > CONFIG.budgets.imperiumFloor) repo.add('error', imperium, 1, `Imperium floor is ${floor} chars (budget ${CONFIG.budgets.imperiumFloor})`);
    if (startup > CONFIG.budgets.imperiumLeafStartup) repo.add('error', imperium, 1, `Imperium leaf startup is ${startup} chars (budget ${CONFIG.budgets.imperiumLeafStartup})`);
  }
  repo.size?.('leaf startup', leaf, CONFIG.budgets.leafStartup);
  if (leaf > CONFIG.budgets.leafStartup) repo.add('error', CONFIG.leafEntrance, 1, `leaf startup Doctrine text is ${leaf} chars (budget ${CONFIG.budgets.leafStartup})`);
}

/** Root startup against its budget; a hook that cannot be loaded is reported. */
async function checkRootStartup(repo, chars) {
  if (!repo.has(CONFIG.sessionStartHook)) return;
  let measured = null;
  try { measured = await rootStartup(repo.root, repo.files, chars); } catch (e) { repo.add('error', CONFIG.sessionStartHook, 1, `cannot measure root startup text: ${e.message}`); }
  if (measured) repo.size?.('root startup', measured.total, CONFIG.budgets.rootStartup);
  if (measured && measured.total > CONFIG.budgets.rootStartup) {
    repo.add('error', CONFIG.sessionStartHook, 1, `root startup Doctrine text is ${measured.total} chars with personality ${measured.personality ?? '(none)'} (budget ${CONFIG.budgets.rootStartup})`);
  }
}

/**
 * Rule 10: startup budgets.
 * @param {number} largestAgentBody length of the largest agent body (from the agent rule)
 */
export async function checkStartupBudgets(repo, largestAgentBody) {
  const chars = (f) => (repo.has(f) ? repo.read(f).length : 0);
  for (const hostEntry of CONFIG.lanes.hostEntries) {
    const size = chars(hostEntry);
    if (repo.has(hostEntry)) repo.size?.(hostEntry, size, CONFIG.budgets.hostEntry);
    if (size > CONFIG.budgets.hostEntry) repo.add('error', hostEntry, 1, `host entry is ${size} chars (budget ${CONFIG.budgets.hostEntry})`);
  }
  checkLeafStartup(repo, chars, largestAgentBody);
  await checkRootStartup(repo, chars);
}

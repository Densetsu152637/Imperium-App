// Repository rules of the docs checker (whole tree, skipped under --paths), run in a fixed order. In a plugin
// checkout the doc-map, the rules baseline, the SessionStart script and the evals README must exist; elsewhere a rule
// without its input is vacuous.
import { existsSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { LOCK, checkCopy } from '../tools-sync.mjs';
import { checkAgents } from './agents.mjs';
import { checkStartupBudgets } from './budgets.mjs';
import { CONFIG } from './config.mjs';
import { checkConflictMarkers } from './conflicts.mjs';
import { checkDocMap } from './docmap.mjs';
import { checkEvals } from './evals.mjs';
import { checkFloorMarkers, checkLanePurity } from './lanes.mjs';
import { roleOf } from './markdown.mjs';
import { checkPrivacy } from './privacy.mjs';
import { checkRules } from './rules.mjs';
import { checkRoleRefs, checkSkillDescriptions, collectSkills, pendingSkills } from './skills.mjs';
import { checkSwarmLexicon } from './swarm-lexicon.mjs';
import { checkWorkflowScripts } from './workflow-scripts.mjs';

/** A plugin checkout must carry the inputs of the mapping, rules and root budget rules, so none turns off silently. */
function checkPluginInputs(repo) {
  if (!repo.has('.claude-plugin/plugin.json')) return;
  for (const f of [CONFIG.docMap, CONFIG.rulesBaseline, CONFIG.sessionStartHook, CONFIG.evalsReadme]) {
    if (!repo.has(f)) repo.add('error', f, 1, 'missing: a plugin checkout needs this file for the docs checker\'s repository rules');
  }
}

/** The copied tools match their lock. Deleting the lock does not turn this off while the plan tool is here. */
function checkToolsCopy(repo) {
  if (!repo.has(LOCK) && !repo.has('scripts/plan.mjs')) return;
  const result = checkCopy(repo.root);
  if (!result.ok) result.error.forEach((message) => repo.add('error', LOCK, 1, message));
}

/** The shared context of the repository rules: file presence, Role lookup and the skill table. */
function makeRepoContext(base) {
  // Tracked files, plus files not yet added (a new doc-map or baseline is checked before its commit).
  const has = (f) => base.fileSet.has(f) || (existsSync(join(base.root, f)) && statSync(join(base.root, f)).isFile());
  const roleCache = new Map();
  const fileRole = (f) => {
    if (!roleCache.has(f)) roleCache.set(f, has(f) && f.endsWith('.md') ? roleOf(base.read(f)) : null);
    return roleCache.get(f);
  };
  const skills = collectSkills(base.files, base.read);
  return { ...base, has, fileRole, skills, pending: new Set(), rootSkill: () => false };
}

/**
 * Run every repository rule in report order.
 * @param {object} base context from `check`: root, files, fileSet, read, anchorsOf, add, release
 */
export async function checkRepository(base) {
  const repo = makeRepoContext(base);
  checkPluginInputs(repo);
  checkToolsCopy(repo);
  checkConflictMarkers(repo);
  const entries = checkDocMap(repo);
  // Skills with a planned doc-map entry on their SKILL.md are mid-migration: the Role cross-checks and the
  // "Root only." pairing skip them; the description length and "Use when" rules still apply.
  repo.pending = pendingSkills(entries);
  repo.rootSkill = (n) => { const s = repo.skills.get(n); return !!s && s.role === 'root' && !repo.pending.has(n); };
  checkSkillDescriptions(repo);
  checkRoleRefs(repo);
  const { largestBody } = checkAgents(repo);
  await checkStartupBudgets(repo, largestBody);
  checkRules(repo);
  checkEvals(repo);
  checkPrivacy(repo);
  checkLanePurity(repo);
  checkFloorMarkers(repo);
  checkWorkflowScripts(repo);
  checkSwarmLexicon(repo);
}

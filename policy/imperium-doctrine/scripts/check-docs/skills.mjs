// Skill rules of the docs checker: the skill table, descriptions (rule 7) and Role cross-checks (rule 8).
import { CONFIG } from './config.mjs';
import { LINK_RE, descriptionHash, linkRel, parseFrontmatter, roleOf, section, stripCode } from './markdown.mjs';

const SKILL_PATH_RE = /^skills\/([^/]+)\/SKILL\.md$/;

/** Map of skill name to { name, file, role, description } for every skills/<name>/SKILL.md. */
export function collectSkills(files, read) {
  const skills = new Map();
  for (const f of files) {
    const m = SKILL_PATH_RE.exec(f);
    if (!m) continue;
    const text = read(f);
    const fm = parseFrontmatter(text) ?? {};
    skills.set(fm.name || m[1], { name: fm.name || m[1], file: f, role: roleOf(text), description: fm.description || '' });
  }
  return skills;
}

/** Names of skills with a planned doc-map entry on their SKILL.md: mid-migration, skipped by the Role checks. */
export function pendingSkills(entries) {
  return new Set(entries.filter((e) => e?.status === 'planned' && SKILL_PATH_RE.test(e.path ?? '')).map((e) => e.path.split('/')[1]));
}

/** One skill's description against the Role pairing, the length limit and the "Use when" rule. */
function checkDescription(repo, s) {
  const isRoot = s.role === 'root';
  // A pending skill's Role line may still change, so only the Role pairing waits for its entry.
  if (!repo.pending.has(s.name) && isRoot !== s.description.startsWith('Root only.')) {
    repo.add('error', s.file, 1, isRoot ? 'a `Role: root` skill\'s description must start "Root only."' : 'only a `Role: root` skill\'s description may start "Root only."');
  }
  if (CONFIG.legacyDescriptions[s.name] === descriptionHash(s.description)) return;
  if (s.description.length > CONFIG.skillDescriptionMaxNew) repo.add('error', s.file, 1, `description is ${s.description.length} chars (new or edited descriptions: max ${CONFIG.skillDescriptionMaxNew})`);
  if (!isRoot && !s.description.startsWith('Use when')) repo.add('error', s.file, 1, 'a new or edited shared skill description must start "Use when"');
}

/** Rule 7: skill descriptions and their total size. Skills with a planned doc-map entry keep the length rules. */
export function checkSkillDescriptions(repo) {
  let total = 0;
  for (const s of repo.skills.values()) {
    total += s.description.length;
    if (s.description) checkDescription(repo, s);
  }
  if (total) repo.size?.('skill descriptions total', total, CONFIG.budgets.skillDescriptionsTotal);
  if (total > CONFIG.budgets.skillDescriptionsTotal) repo.add('error', 'skills', 1, `skill descriptions total ${total} chars (budget ${CONFIG.budgets.skillDescriptionsTotal})`);
}

/**
 * Rule 8 (scan): lines of file f that name a root-only skill (when `names`) or link a root-role file, outside a
 * "Never" table row.
 */
export function scanRoleRefs(repo, f, lines, offset, { names = true } = {}) {
  const stripped = stripCode(lines.join('\n'));
  lines.forEach((line, i) => {
    const ln = offset + i + 1;
    const cells = /^\s*\|/.test(line) ? line.trim().replace(/^\||\|$/g, '').split('|').map((c) => c.trim()) : null;
    const never = !!cells && cells.length > 1 && /^Never\b/.test(cells[1]);
    for (const m of line.matchAll(/doctrine:([a-z0-9]+(?:-[a-z0-9]+)*)/g)) {
      if (names && repo.rootSkill(m[1]) && !never) repo.add('error', f, ln, `names root-only skill \`doctrine:${m[1]}\` outside a "Never" row`);
    }
    for (const m of (stripped[i] ?? '').matchAll(LINK_RE)) {
      const rel = linkRel(repo.root, f, m[1]);
      if (!rel || rel === f) continue;
      const sk = /^skills\/([^/]+)\//.exec(rel);
      if (sk && repo.pending.has(sk[1])) continue;
      if (repo.fileRole(rel) === 'root' && !never) repo.add('error', f, ln, `links root-only file ${rel}`);
    }
  });
}

/** Whether a Markdown file is read by leaves: Role shared or leaf, or a file of a skill that is not Role root. */
function isLeafFacing(repo, f, sk) {
  const role = repo.fileRole(f);
  const skillFile = sk ? `skills/${sk[1]}/SKILL.md` : null;
  return role === 'shared' || role === 'leaf' || (role === null && !!skillFile && repo.fileRole(skillFile) !== 'root');
}

/** Rule 8: the leaf entrance and every leaf-facing file avoid root-only skills and root-role links. */
export function checkRoleRefs(repo) {
  if (repo.has(CONFIG.leafEntrance)) {
    // The whole entrance: its return steps name skills too, not only the index rows.
    const text = repo.read(CONFIG.leafEntrance);
    if (!section(text, CONFIG.leafIndexHeading)) repo.add('error', CONFIG.leafEntrance, 1, `"## ${CONFIG.leafIndexHeading}" section missing`);
    scanRoleRefs(repo, CONFIG.leafEntrance, text.split('\n'), 0);
  }
  // Leaf-facing files may name a root-only skill (the host refuses it to a leaf), but a link to a root-role file
  // would send a leaf into root text.
  for (const f of repo.files) {
    if (!f.endsWith('.md') || f === CONFIG.leafEntrance || f.startsWith(`${CONFIG.agentsDir}/`)) continue;
    if (CONFIG.excludeDirs.some((d) => f === d || f.startsWith(`${d}/`))) continue;
    const sk = /^skills\/([^/]+)\//.exec(f);
    if (sk && repo.pending.has(sk[1])) continue;
    if (isLeafFacing(repo, f, sk)) scanRoleRefs(repo, f, repo.read(f).split('\n'), 0, { names: false });
  }
}

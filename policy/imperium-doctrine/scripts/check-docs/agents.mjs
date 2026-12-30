// Rule 9 of the docs checker: agents/*.md frontmatter, preloaded skills and Role line.
import { CONFIG } from './config.mjs';
import { FRONTMATTER_FIELD, body, parseFrontmatter } from './markdown.mjs';
import { scanRoleRefs } from './skills.mjs';

/** Report duplicate keys using raw declarations, including each repeated key’s first source line. */
function checkDuplicateKeys(repo, file, raw, end) {
  const firstDeclaration = new Map();
  for (let i = 1; i < end; i++) {
    const key = FRONTMATTER_FIELD.exec(raw[i])?.[1];
    if (!key) continue;
    const firstLine = firstDeclaration.get(key);
    if (firstLine) {
      repo.add('error', file, i + 1, `duplicate agent frontmatter key \`${key}\` (first declared on line ${firstLine})`);
    } else {
      firstDeclaration.set(key, i + 1);
    }
  }
}

/** Name, description and key checks of an agent's frontmatter; returns the description length. */
function checkAgentHead(repo, f, fm, raw, end) {
  const stem = f.slice(CONFIG.agentsDir.length + 1, -3);
  for (const k of Object.keys(fm)) if (!CONFIG.agentKeys.includes(k)) repo.add('error', f, 1, `agent frontmatter key \`${k}\` is not allowed (allowed: ${CONFIG.agentKeys.join(', ')})`);
  if (!fm.name) repo.add('error', f, 1, 'agent `name` missing');
  else if (!/^[a-z0-9]+(-[a-z0-9]+)*$/.test(fm.name)) repo.add('error', f, 1, `agent name "${fm.name}" is not kebab-case`);
  else if (fm.name !== stem) repo.add('error', f, 1, `agent name "${fm.name}" does not equal file stem "${stem}"`);
  if (!CONFIG.agentTiers.includes(fm.tier)) repo.add('error', f, 1, `agent \`tier\` must be one of ${CONFIG.agentTiers.join(', ')} (got ${fm.tier ? `"${fm.tier}"` : 'none'}); frontier and a missing tier are not allowed as a default`);
  const di = raw.findIndex((l, i) => i > 0 && i < end && /^description:/.test(l));
  const d = fm.description ?? '';
  if (!d) { repo.add('error', f, 1, 'agent `description` missing or empty'); return 0; }
  const v = raw[di].replace(/^description:\s*/, '');
  if (/^[>|]/.test(v) || (di + 1 < end && /^\s+\S/.test(raw[di + 1]))) repo.add('error', f, di + 1, 'agent description must be one line');
  if (d.length > CONFIG.agentDescriptionMax) repo.add('error', f, di + 1, `agent description is ${d.length} chars (max ${CONFIG.agentDescriptionMax})`);
  if (!d.startsWith(CONFIG.agentDescriptionPrefix)) repo.add('error', f, di + 1, `agent description must start "${CONFIG.agentDescriptionPrefix}"`);
  return d.length;
}

/** The skill names in an agent's `skills:` key: inline list, single value or block list. */
function preloadedSkills(raw, ki, end) {
  const v = raw[ki].replace(/^skills:\s*/, '').trim();
  let list = [];
  if (v.startsWith('[')) list = v.replace(/^\[|\]$/g, '').split(',');
  else if (v) list = [v];
  else for (let i = ki + 1; i < end && /^\s*-\s+/.test(raw[i]); i++) list.push(raw[i].replace(/^\s*-\s+/, ''));
  return list.map((x) => x.trim().replace(/^["']|["']$/g, '').replace(/^doctrine:/, '')).filter(Boolean);
}

/** Preloaded skills exist and none is root-only. */
function checkPreloads(repo, f, raw, end) {
  const ki = raw.findIndex((l, i) => i > 0 && i < end && /^skills:/.test(l));
  if (ki <= 0) return;
  for (const s of preloadedSkills(raw, ki, end)) {
    if (!repo.skills.has(s)) repo.add('error', f, ki + 1, `agent preloads unknown skill "${s}"`);
    else if (repo.rootSkill(s)) repo.add('error', f, ki + 1, `agent preloads root-only skill "${s}"`);
  }
}

/** Body carries `Role: leaf.` and no other Role line. */
function checkAgentRole(repo, f, b) {
  const roles = [...b.matchAll(/^Role: ([A-Za-z]+)/gm)].map((m) => m[1]);
  if (!/^Role: leaf\./m.test(b) || roles.some((r) => r !== 'leaf')) repo.add('error', f, 1, 'agent body must carry `Role: leaf.` and no other Role line');
}

/**
 * Rule 9: check every agent file.
 * @returns {{ descriptionTotal: number, largestBody: number }} sizes the startup budgets use
 */
export function checkAgents(repo) {
  const agentFiles = repo.files.filter((f) => new RegExp(`^${CONFIG.agentsDir}/[^/]+\\.md$`).test(f));
  let descriptionTotal = 0;
  let largestBody = 0;
  for (const f of agentFiles) {
    const text = repo.read(f);
    const fm = parseFrontmatter(text);
    const b = body(text);
    largestBody = Math.max(largestBody, b.length);
    if (!fm) { repo.add('error', f, 1, 'missing YAML frontmatter'); continue; }
    const raw = text.split('\n');
    const end = raw.indexOf('---', 1);
    checkDuplicateKeys(repo, f, raw, end);
    descriptionTotal += checkAgentHead(repo, f, fm, raw, end);
    checkPreloads(repo, f, raw, end);
    checkAgentRole(repo, f, b);
    scanRoleRefs(repo, f, raw, 0);
  }
  if (descriptionTotal) repo.size?.('agent descriptions total', descriptionTotal, CONFIG.budgets.agentDescriptionsTotal);
  if (descriptionTotal > CONFIG.budgets.agentDescriptionsTotal) repo.add('error', CONFIG.agentsDir, 1, `agent descriptions total ${descriptionTotal} chars (budget ${CONFIG.budgets.agentDescriptionsTotal})`);
  return { descriptionTotal, largestBody };
}

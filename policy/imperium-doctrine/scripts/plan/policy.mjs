// policy.json, beside plan.json: which branches count as merged, which releases a repository waits for, and the scheduling
// settings of `next`. The file is optional. Without it no branch is listed, so only accepted (`done`) work unlocks anything.
// An unknown key is an error, because a misspelled rule would otherwise be a rule that silently does not apply.
import fs from 'node:fs';
import path from 'node:path';
import { repoKey } from './repos.mjs';
import { attempt, err, idCompare, ok } from './result.mjs';
import { GROUP_RE, ID_RE } from './schema.mjs';

const KEYS = ['schema', 'bases', 'consumes', 'areas', 'hot', 'caps', 'priority', 'forests'];
const FOREST_KEYS = ['maxNodes', 'hardMax', 'pairs', 'shareLimit', 'appendOnly'];
const CAP_KEYS = ['total', 'perRepo', 'security', 'large', 'pendingCi', 'localBuilds'];
const HOT_KEYS = ['repo', 'path', 'closeOut'];
const BRANCH_RE = /^[A-Za-z0-9*][A-Za-z0-9._/*+-]*$/;

const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const isText = (v) => typeof v === 'string' && v.trim() !== '';
const isTextList = (v) => Array.isArray(v) && v.length > 0 && v.every(isText);
const isCount = (v) => Number.isInteger(v) && v >= 0;

const emptyPolicy = () => ({ present: false, bases: new Map(), consumes: new Map(), areas: new Map(), hot: [], caps: {}, priority: new Map() });

/** A branch pattern may use `*` inside one path segment, but a pattern of only stars would list every branch. */
const badPattern = (p) => !BRANCH_RE.test(p) || !/[A-Za-z0-9]/.test(p);

/**
 * Check a parsed policy and bring its repository names to their one GitHub name. `plan` gives the aliases.
 * The repository maps of the result are keyed by repoKey.
 */
export function checkPolicy(raw, plan) {
  if (!isObj(raw)) return err('policy.json must be an object');
  const problems = [];
  const bad = (message) => problems.push(message);
  const unknown = (value, allowed, at) => Object.keys(value).filter((k) => !allowed.includes(k)).forEach((k) => bad(`${at}unknown key ${k}`));
  const section = (value, at) => {
    if (value === undefined) return [];
    if (isObj(value)) return Object.entries(value);
    bad(`${at} must be an object`);
    return [];
  };
  /** Entries of an object keyed by repository, as a Map from repoKey to the value `each` returns. */
  const byRepo = (value, at, each) => {
    const out = new Map();
    for (const [name, inner] of section(value, at)) {
      const key = repoKey(plan, name);
      if (!key) bad(`${at}: ${name} is not an owner/name repository; declare it with repo alias`);
      else if (out.has(key)) bad(`${at}: ${name} names a repository that is already listed`);
      else out.set(key, each(inner, `${at}.${name}`));
    }
    return out;
  };

  unknown(raw, KEYS, '');
  if (raw.schema !== 1) bad(`schema must be 1 (got ${JSON.stringify(raw.schema)})`);
  const policy = { ...emptyPolicy(), present: true };
  policy.bases = byRepo(raw.bases, 'bases', (list, at) => {
    if (!isTextList(list)) bad(`${at} must be a list of branch names`);
    else list.filter(badPattern).forEach((p) => bad(`${at}: ${JSON.stringify(p)} is not a branch name or pattern`));
    return Array.isArray(list) ? list : [];
  });
  policy.consumes = byRepo(raw.consumes, 'consumes', (inner, at) => byRepo(inner, at, (how, where) => {
    if (!['merged', 'release'].includes(how)) bad(`${where} must be "merged" or "release"`);
    return how;
  }));
  policy.areas = byRepo(raw.areas, 'areas', (inner, at) => new Map(section(inner, at).map(([name, folders]) => {
    if (!isTextList(folders)) bad(`${at}.${name} must be a list of folders`);
    return [name, folders];
  })));
  if (raw.hot !== undefined && !Array.isArray(raw.hot)) bad('hot must be a list');
  else policy.hot = (raw.hot ?? []).flatMap((entry, i) => {
    if (!isObj(entry)) return bad(`hot[${i}] must be an object`), [];
    unknown(entry, HOT_KEYS, `hot[${i}]: `);
    const repo = isText(entry.repo) ? repoKey(plan, entry.repo) : null;
    if (!repo) bad(`hot[${i}]: repo must be an owner/name repository`);
    if (!isText(entry.path)) bad(`hot[${i}]: path must be a non-empty string`);
    if (entry.closeOut !== undefined && !(isText(entry.closeOut) && ID_RE.test(entry.closeOut))) bad(`hot[${i}]: closeOut must be a node ID`);
    return [{ ...entry, repo }];
  });
  for (const [name, value] of section(raw.caps, 'caps')) {
    if (!CAP_KEYS.includes(name)) bad(`caps: unknown key ${name}`);
    else if (name !== 'perRepo') {
      if (!isCount(value)) bad(`caps.${name} must be a whole number`);
      policy.caps[name] = value;
    } else {
      const { default: common, ...repos } = isObj(value) ? value : {};
      if (!isObj(value)) bad('caps.perRepo must be an object');
      if (common !== undefined && !isCount(common)) bad('caps.perRepo.default must be a whole number');
      const each = byRepo(repos, 'caps.perRepo', (n, at) => (isCount(n) || bad(`${at} must be a whole number`), n));
      policy.caps.perRepo = { default: common, repos: each };
    }
  }
  policy.priority = new Map(section(raw.priority, 'priority').map(([name, value]) => {
    const target = name.startsWith('group:') ? GROUP_RE.test(name.slice(6)) : ID_RE.test(name);
    if (!target) bad(`priority: ${name} is neither a node ID nor group:<group>`);
    if (typeof value !== 'number' || !Number.isFinite(value)) bad(`priority.${name} must be a number`);
    return [name, value];
  }));
  if (raw.forests !== undefined) {
    const forest = Object.fromEntries(section(raw.forests, 'forests'));
    for (const [name, value] of Object.entries(forest)) {
      if (!FOREST_KEYS.includes(name)) bad(`forests: unknown key ${name}`);
      else if (name === 'appendOnly') { if (!Array.isArray(value) || !value.every(isText)) bad('forests.appendOnly must be a list of patterns'); }
      else if (!isCount(value) || value < 1) bad(`forests.${name} must be a whole number above 0`);
    }
    if ((forest.maxNodes ?? 4) > (forest.hardMax ?? 6)) bad('forests.maxNodes cannot be above forests.hardMax');
    policy.forests = forest;
  }
  return problems.length ? err(`policy.json: ${problems[0]}${problems.length > 1 ? ` (and ${problems.length - 1} more)` : ''}`) : ok(policy);
}

/** Read the policy of a plan folder. A missing file is an empty policy; an unreadable or invalid one is an error. */
export function readPolicy(dir, plan) {
  const file = path.join(dir, 'policy.json');
  if (!fs.existsSync(file)) return ok(emptyPolicy());
  const raw = attempt(() => JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\p{Cf}/u, '')));
  return raw.ok ? checkPolicy(raw.value, plan) : err(`policy.json is not readable: ${raw.error}`);
}

const escapeRe = (s) => s.replace(/[.+?^${}()|[\]\\]/g, '\\$&');
const matches = (pattern, branch) => new RegExp(`^${pattern.split('*').map(escapeRe).join('[^/]*')}$`).test(branch);

/** True when the policy lists this branch of this repository (repoKey) as a base. */
export const isListed = (policy, repo, branch) => (policy.bases.get(repo) ?? []).some((p) => matches(p, branch));

/** Listed branches in order of preference: the order of the policy, then the highest name (release/1.10 before release/1.9). */
export function byPreference(policy, repo) {
  const patterns = policy.bases.get(repo) ?? [];
  const rank = (branch) => patterns.findIndex((p) => matches(p, branch));
  return (a, b) => rank(a) - rank(b) || idCompare(b, a);
}

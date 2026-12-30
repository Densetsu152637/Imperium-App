// Versioned schema of a plan directory: plan.json (the plan document) and nodes/<id-slug>.json (one file per node).
// Validators return a list of messages; an empty list means valid. Unknown fields are refused so a typo is caught.
import { externalProblems, looksExternal } from './external-ref.mjs';
import { baseSchema, FOREST_SCHEMA_VERSION, malformedRequirements, requirementsOn, REQUIREMENTS_SCHEMA_VERSION, validArtifacts } from './requirements.mjs';
import { uniqSorted } from './result.mjs';
import { checkCriterionRevision, REVISION_RE } from './revision.mjs';

export const SCHEMA_VERSION = 1;
export const STATUSES = ['pending', 'in progress', 'in review', 'blocked', 'done', 'owner-deferred'];
export const KINDS = ['pr', 'decision', 'input', 'review', 'task', 'unrefined'];
export const SIZES = ['minor-set', 'few-medium', 'large'];
export const ID_RE = /^(?=.{1,60}$)[A-Za-z0-9][A-Za-z0-9._/-]*(?:#[1-9][0-9]*)?$/;
export const GROUP_RE = /^[A-Za-z0-9][A-Za-z0-9 ._/-]{0,59}$/;
/** A pull request or issue reference: owner/repo#N. */
export const REF_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#[1-9][0-9]*$/;

const NODE_KEYS = ['id', 'title', 'group', 'kind', 'status', 'size', 'security', 'securityReason', 'blockedReason', 'repos', 'paths', 'depends', 'acceptance', 'aliases', 'issues', 'prs', 'notes'];
const OPTIONAL_NODE_KEYS = ['owner', 'source', 'requested', 'forest', 'tree'];
const FOREST_KEYS = ['id', 'title', 'repo', 'pinned', 'reason', 'branch', 'pr'];
const SET_KEYS = ['repos', 'paths', 'depends', 'aliases', 'issues', 'prs'];
const isStr = (v) => typeof v === 'string';
const strList = (v) => Array.isArray(v) && v.every(isStr);
const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const isReport = (r) => isObj(r) && ['text', 'by', 'at'].every((k) => isStr(r[k]));
const isAcceptance = (a) => isObj(a) && isStr(a.text) && Boolean(a.text.trim()) && typeof a.done === 'boolean' && isStr(a.origin) && ID_RE.test(a.origin) && ['evidence', 'unmet'].every((k) => !(k in a) || isStr(a[k]))
  && (!('reported' in a) || isReport(a.reported))
  && (!('checkoff' in a) || (isReport(a.checkoff) && typeof a.checkoff.pending === 'boolean'
    && isStr(a.checkoff.criterion) && REVISION_RE.test(a.checkoff.criterion)));

const awaitingCheckoffDecision = (item) => item.checkoff?.pending === true && !item.done && item.unmet === undefined && item.evidence === undefined;

/** Whether a current worker tick still awaits a coordinator decision. */
export const isPendingCheckoff = (item) => awaitingCheckoffDecision(item) && item.checkoff.criterion === checkCriterionRevision(item);

/** Whether the stored worker tick concerns an earlier criterion. */
export const isStaleCheckoff = (item) => awaitingCheckoffDecision(item) && item.checkoff.criterion !== checkCriterionRevision(item);

/** A separate observation, excluding the copy of worker evidence kept for older writers. */
export function otherObservation({ checkoff, reported }) {
  if (checkoff && ['text', 'by', 'at'].every((field) => checkoff[field] === reported?.[field])) return undefined;
  return reported;
}

/** Preserve the worker's evidence when a coordinator records a decision. */
export const settleCheckoff = (item) => item.checkoff?.pending ? { ...item, checkoff: { ...item.checkoff, pending: false } } : item;

function checklistProblems(items, at, schema, allowMalformed = false) {
  if (!Array.isArray(items)) return [`${at}: acceptance must be a checklist`];
  return items.flatMap((item, index) => {
    const check = `${at}.acceptance[${index}]`;
    if (!isAcceptance(item)) return [`${check}: invalid acceptance item`];
    if (schema < REQUIREMENTS_SCHEMA_VERSION && Object.hasOwn(item, 'requires')) return [`${check}: requires plan schema ${REQUIREMENTS_SCHEMA_VERSION}`];
    return allowMalformed ? [] : malformedRequirements(item, ID_RE).map((field) => `${check}: malformed ${field}`);
  });
}

/** A real calendar day as YYYY-MM-DD. */
export const isDay = (v) => isStr(v) && /^\d{4}-\d{2}-\d{2}$/.test(v) && !Number.isNaN(Date.parse(v)) && new Date(v).toISOString().startsWith(v);

/** A node with every field present; `fields` overrides the defaults. */
export function newNode(fields) {
  return {
    id: '', title: '', group: 'default', kind: 'pr', status: 'pending', size: null,
    security: false, securityReason: '', blockedReason: '',
    repos: [], paths: [], depends: [], acceptance: [], aliases: [], issues: [], prs: [], notes: '',
    ...fields,
  };
}

/** Messages for everything wrong with one node object. */
export function validateNode(n, schema = REQUIREMENTS_SCHEMA_VERSION, { allowMalformed = false } = {}) {
  if (!isObj(n)) return ['node must be an object'];
  const m = [];
  for (const k of Object.keys(n)) if (!NODE_KEYS.includes(k) && !OPTIONAL_NODE_KEYS.includes(k)) m.push(`unknown field ${k}`);
  for (const k of NODE_KEYS) if (!(k in n)) m.push(`missing field ${k}`);
  if (m.length) return m;
  if (!isStr(n.id) || !ID_RE.test(n.id)) m.push('id must be 1 to 60 characters: letters, digits, . _ / - and an optional #number suffix');
  if (!isStr(n.title) || !n.title.trim()) m.push('title must be a non-empty string');
  if (!isStr(n.group) || !GROUP_RE.test(n.group)) m.push('group must be 1 to 60 characters: letters, digits, spaces, . _ / -');
  if (!KINDS.includes(n.kind)) m.push(`kind must be one of ${KINDS.join(', ')}`);
  if (!STATUSES.includes(n.status)) m.push(`status must be one of ${STATUSES.join(', ')}`);
  if (n.size !== null && !SIZES.includes(n.size)) m.push(`size must be null or one of ${SIZES.join(', ')}`);
  if (typeof n.security !== 'boolean') m.push('security must be true or false');
  if (!isStr(n.securityReason)) m.push('securityReason must be a string');
  else if (n.security === true && !n.securityReason.trim()) m.push('a security node needs a securityReason');
  if (!isStr(n.blockedReason)) m.push('blockedReason must be a string');
  for (const k of ['repos', 'paths']) if (!strList(n[k])) m.push(`${k} must be a list of strings`);
  // A dependency may name a node of another plan, `<name>:<id>`; `check` says whether the name is declared.
  if (!strList(n.depends) || !n.depends.every((x) => ID_RE.test(x) || looksExternal(x, ID_RE))) m.push('depends must be a list of valid IDs');
  if (!strList(n.aliases) || !n.aliases.every((x) => ID_RE.test(x))) m.push('aliases must be a list of valid IDs');
  for (const k of ['issues', 'prs']) if (!strList(n[k]) || !n[k].every((x) => REF_RE.test(x))) m.push(`${k} must be a list of owner/repo#N references`);
  if (!Array.isArray(n.acceptance)) m.push('acceptance must be a list');
  else {
    n.acceptance.forEach((a, i) => {
      if (!isAcceptance(a)) {
        m.push(`acceptance item ${i + 1} needs valid text, done, origin and optional requirements or evidence`);
      } else if (schema < REQUIREMENTS_SCHEMA_VERSION && Object.hasOwn(a, 'requires')) {
        m.push(`acceptance item ${i + 1} requires plan schema ${REQUIREMENTS_SCHEMA_VERSION}`);
      } else if (!allowMalformed) {
        m.push(...malformedRequirements(a, ID_RE).map((field) => `acceptance item ${i + 1}: malformed ${field}`));
      }
    });
  }
  if (!isStr(n.notes)) m.push('notes must be a string');
  if ('owner' in n && !isStr(n.owner)) m.push('owner must be a string');
  if ('forest' in n !== 'tree' in n) m.push('forest and tree go together');
  else if ('forest' in n) {
    if (schema < FOREST_SCHEMA_VERSION) m.push(`forest requires plan schema ${FOREST_SCHEMA_VERSION}`);
    if (!isStr(n.forest) || !ID_RE.test(n.forest) || !isStr(n.tree) || !ID_RE.test(n.tree)) m.push('forest and tree must be valid IDs');
  }
  if ('requested' in n && !isDay(n.requested)) m.push('requested must be a date, YYYY-MM-DD');
  if ('source' in n && (!isObj(n.source) || !isStr(n.source.ref) || !isStr(n.source.status) || !Number.isInteger(n.source.rowLine) || !Number.isInteger(n.source.bodyLine))) {
    m.push('source must have ref, status, rowLine and bodyLine');
  }
  if (n.depends?.includes?.(n.id)) m.push('a node cannot depend on itself');
  return m;
}

/** Messages for a repository alias map: name to repository, where every repository also maps to itself. */
function repoAliasProblems(map) {
  if (!isObj(map)) return ['repoAliases must be an object of name to repository'];
  return Object.entries(map).flatMap(([name, target]) => {
    if (!name.trim() || !isStr(target) || !target.trim()) return ['repoAliases: names and repositories must be non-empty strings'];
    return Object.hasOwn(map, target) && map[target] === target ? [] : [`repoAliases: ${name} points at ${target}, which does not map to itself`];
  });
}

/** Messages for `delivery`: what root confirmed about each node (see plan/accept.mjs). */
function deliveryProblems(map) {
  if (!isObj(map)) return ['delivery must be an object of node ID to confirmation'];
  return Object.entries(map).flatMap(([id, d]) => {
    const at = `delivery.${id}`;
    if (!ID_RE.test(id) || !isObj(d)) return [`${at} must be a confirmation under a valid node ID`];
    const badPrs = 'prs' in d && !(strList(d.prs) && d.prs.length > 0 && d.prs.every((r) => REF_RE.test(r)));
    const isCleared = (r) => isObj(r) && isStr(r.by) && isStr(r.note) && Boolean(r.note.trim());
    const badReverts = 'reverts' in d && !(Array.isArray(d.reverts) && d.reverts.every(isCleared));
    return [
      ...(badPrs ? [`${at}: prs must be a non-empty list of owner/repo#N references`] : []),
      ...(badReverts ? [`${at}: reverts must be a list of { by, note }`] : []),
      ...('titleUncovered' in d && !(isStr(d.titleUncovered) && d.titleUncovered.trim()) ? [`${at}: titleUncovered must be a non-empty string`] : []),
    ];
  });
}

/** Messages for everything wrong with the plan document. */
export function validatePlanDoc(p, { allowMalformed = false } = {}) {
  if (!isObj(p)) return ['plan.json must be an object'];
  const m = [];
  if (typeof p.schema !== 'number') m.push('schema must be a number');
  else if (p.schema > FOREST_SCHEMA_VERSION) m.push(`schema ${p.schema} is newer than this tool understands (${FOREST_SCHEMA_VERSION}); update Imperium-Tools`);
  else if (![SCHEMA_VERSION, REQUIREMENTS_SCHEMA_VERSION, FOREST_SCHEMA_VERSION].includes(p.schema)) m.push(`schema ${p.schema} is not supported (expected ${SCHEMA_VERSION} or ${REQUIREMENTS_SCHEMA_VERSION})`);
  if (p.schema === FOREST_SCHEMA_VERSION) {
    if (![SCHEMA_VERSION, REQUIREMENTS_SCHEMA_VERSION].includes(p.forestBase)) m.push(`forestBase must be ${SCHEMA_VERSION} or ${REQUIREMENTS_SCHEMA_VERSION}`);
    const ids = new Set();
    if (!Array.isArray(p.forests)) m.push('forests must be a list');
    else p.forests.forEach((f, i) => {
      const isValid = isObj(f) && Object.keys(f).every((k) => FOREST_KEYS.includes(k)) && isStr(f.id) && ID_RE.test(f.id) && !ids.has(f.id)
        && ['title', 'repo'].every((k) => isStr(f[k])) && typeof f.pinned === 'boolean' && ['reason', 'branch', 'pr'].every((k) => !(k in f) || isStr(f[k]));
      if (!isValid) m.push(`forests[${i}]: needs a new id, title, repo and pinned, with optional reason, branch and pr`);
      else ids.add(f.id);
    });
  } else if ('forests' in p || 'forestBase' in p) m.push(`forests need schema ${FOREST_SCHEMA_VERSION}`);
  if ('artifacts' in p && (!requirementsOn(p) || !validArtifacts(p.artifacts, ID_RE))) {
    m.push(`artifacts needs schema ${REQUIREMENTS_SCHEMA_VERSION} and valid artifact, version and producer records`);
  }
  if (!isStr(p.title) || !p.title.trim()) m.push('title must be a non-empty string');
  if ('source' in p && (!isObj(p.source) || !isStr(p.source.ref) || !isStr(p.source.revision))) m.push('source must have ref and revision');
  if ('repoAliases' in p) m.push(...repoAliasProblems(p.repoAliases));
  if ('delivery' in p) m.push(...deliveryProblems(p.delivery));
  if ('externalPlans' in p) m.push(...externalProblems(p.externalPlans));
  const list = (key, each) => {
    if (!Array.isArray(p[key])) { m.push(`${key} must be a list`); return; }
    const seen = new Set();
    p[key].forEach((x, i) => {
      if (!isObj(x)) { m.push(`${key}[${i}] must be an object`); return; }
      each(x, `${key}[${i}]`);
      if (isStr(x.id)) { if (seen.has(x.id)) m.push(`${key}[${i}]: duplicate id ${x.id}`); seen.add(x.id); }
    });
  };
  list('groups', (g, at) => {
    if (!isStr(g.id) || !GROUP_RE.test(g.id)) m.push(`${at}: invalid id`);
    if (!isStr(g.title)) m.push(`${at}: title must be a string`);
    if ('goal' in g && !isStr(g.goal)) m.push(`${at}: goal must be a string`);
  });
  list('gates', (g, at) => {
    if (!isStr(g.id) || !ID_RE.test(g.id)) m.push(`${at}: invalid id`);
    if (!isStr(g.title)) m.push(`${at}: title must be a string`);
    if (typeof g.open !== 'boolean') m.push(`${at}: open must be true or false`);
    if (!strList(g.groups) || !strList(g.nodes)) m.push(`${at}: groups and nodes must be lists of strings`);
    for (const key of ['dependsOnNodes', 'dependsOnGates', 'rollupGroups']) {
      if (key in g && !strList(g[key])) m.push(`${at}: ${key} must be a list of strings`);
    }
    if ('acceptance' in g) m.push(...checklistProblems(g.acceptance, at, baseSchema(p), allowMalformed));
  });
  list('revisions', (r, at) => {
    if (!Number.isInteger(r.rev) || !isStr(r.date) || !isStr(r.op) || !isStr(r.note)) m.push(`${at}: needs rev (integer), date, op and note`);
  });
  list('moves', (v, at) => {
    if (!isStr(v.id) || !isStr(v.ref) || !isStr(v.title)) m.push(`${at}: needs id, title and ref`);
    if ('aliases' in v && (!strList(v.aliases) || !v.aliases.every((id) => ID_RE.test(id)))) m.push(`${at}: aliases must be valid IDs`);
    if ('acceptance' in v) m.push(...checklistProblems(v.acceptance, at, baseSchema(p)));
  });
  return m;
}

// Repositories renamed on GitHub. Plans written under the old name are read as the new one, so both names are one reference.
const OWNER_PREFIX = 'densetsu152637/';
const RENAMED_REPOS = { 'imperium-ai': 'Imperium-App' };

/** The current name for a bare or Densetsu152637-qualified repository name; anything else is returned unchanged. */
export function currentRepo(name) {
  const qualified = name.toLowerCase().startsWith(OWNER_PREFIX);
  const short = name.slice(qualified ? OWNER_PREFIX.length : 0).toLowerCase();
  return Object.hasOwn(RENAMED_REPOS, short) ? name.slice(0, qualified ? OWNER_PREFIX.length : 0) + RENAMED_REPOS[short] : name;
}

/** Apply currentRepo to the repository part of an owner/repo#N reference, a repo name or a repo:path claim. */
const renameBefore = (separator) => (value) => {
  const at = value.indexOf(separator);
  return at < 0 ? value : currentRepo(value.slice(0, at)) + value.slice(at);
};
export const currentRef = renameBefore('#');
const RENAMERS = { repos: currentRepo, paths: renameBefore(':'), issues: currentRef, prs: currentRef };

/** A valid node with renamed repositories brought up to date and the duplicates that leaves removed. */
export function renameNodeRepos(n) {
  const out = { ...n };
  for (const [k, rename] of Object.entries(RENAMERS)) out[k] = [...new Set(n[k].map(rename))];
  return out;
}

/** A plan document whose issue moves, repository aliases and confirmations point at current repository names. */
export function renamePlanRepos(plan) {
  const out = { ...plan };
  if (isObj(plan.repoAliases)) out.repoAliases = Object.fromEntries(Object.entries(plan.repoAliases).map(([k, v]) => [currentRepo(k), isStr(v) ? currentRepo(v) : v]));
  if (isObj(plan.delivery)) out.delivery = Object.fromEntries(Object.entries(plan.delivery).map(([id, d]) => [id, strList(d?.prs) ? { ...d, prs: d.prs.map(currentRef) } : d]));
  if (!Array.isArray(plan.moves)) return out;
  return { ...out, moves: plan.moves.map((m) => (typeof m?.ref === 'string' ? { ...m, ref: currentRef(m.ref) } : m)) };
}

/** A node with its set-like lists sorted and de-duplicated (acceptance keeps its order). */
export function normalizeNode(n) {
  const out = { ...n };
  for (const k of SET_KEYS) out[k] = uniqSorted(RENAMERS[k] ? n[k].map(RENAMERS[k]) : n[k]);
  return out;
}

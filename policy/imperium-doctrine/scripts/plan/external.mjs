// Dependencies on nodes of another repository's plan. The other plan is only ever read, from a linked checkout (`git
// ls-tree` and `cat-file`, never a fetch) or, in `external refresh`, through gh. Everything read from it is untrusted data:
// sizes are limited, it is parsed with this tool's own validators, no path in it is opened and none of its text reaches a
// command line. The links and the stored facts belong to this machine and are never committed.
import fs from 'node:fs';
import path from 'node:path';
import { howToDeclare, looksExternal, NAME_RE, externalProblems, splitRef } from './external-ref.mjs';
import { git, gitWith, realPath } from './git.mjs';
import { runGh } from './github.mjs';
import { buildSchedule } from './schedule.mjs';
import { repoKey } from './repos.mjs';
import { attempt, err, idCompare, ok, usageErr } from './result.mjs';
import { ID_RE, REF_RE, renameNodeRepos, renamePlanRepos, STATUSES, validateNode, validatePlanDoc } from './schema.mjs';
import { editing, reading } from './snapshot.mjs';
import { normalUrl, planKey, stateDir } from './state.mjs';
import { commitChanges } from './store.mjs';
import { age, clean } from './text.mjs';

const MAX_NODES = 3000;
const MAX_FILE = 256 * 1024;
const MAX_PLAN_FILE = 2 * 1024 * 1024;
const MAX_TOTAL = 16 * 1024 * 1024;
const OLD_MS = 24 * 60 * 60 * 1000;
const SHA_RE = /^[0-9a-f]{40,64}$/;

/** Git in the checkout of another repository: a partial clone must not fetch what it lacks. */
const readWith = (checkout, options, ...args) => gitWith(checkout, { ...options, noLazyFetch: true }, ...args);
function readGit(checkout, ...args) {
  const r = readWith(checkout, {}, ...args);
  return r.ok ? ok(r.value.replace(/\r?\n$/, '')) : r;
}
const sameDecl = (a, b) => typeof a?.repo === 'string' && typeof b?.repo === 'string' &&
  a.repo.toLowerCase() === b.repo.toLowerCase() && a.path === b.path && a.branch === b.branch;
const declaredAs = (plan, decl) => Object.entries(plan.externalPlans ?? {}).find(([, entry]) => sameDecl(entry, decl))?.[0];

/** Whether a checkout comes from the declared repository: an error when GitHub says otherwise, `unchecked` when nothing does. */
function originOf(checkout, decl) {
  const url = readGit(checkout, 'config', '--get', 'remote.origin.url');
  const home = url.ok ? normalUrl(url.value) : '';
  if (!home.startsWith('github.com/')) return ok({ unchecked: `the origin of ${checkout} is not on GitHub, so it is not checked to be ${decl.repo}` });
  return home === `github.com/${decl.repo.toLowerCase()}` ? ok({}) : err(`${checkout} comes from ${home}, not from ${decl.repo}`);
}

/** How old the facts are: a linked checkout is as new as its commit, not as the moment it was read. */
const factsText = (source, now) => [
  ...(source.fromLink ? [`commit of ${source.committedAt.slice(0, 10)}`] : []),
  ...(source.live ? [] : [`read ${age(source.readAt, now)}`]),
].join(', ');

/** Local IDs, aliases, moved IDs and dependencies of a plan. */
const namesIn = ({ plan, nodes }) => [...nodes.values()].flatMap((n) => [n.id, ...n.aliases, ...n.depends])
  .concat(plan.moves.flatMap((m) => [m.id, ...(m.aliases ?? [])]));

/** The references to other plans among the dependencies of these nodes. */
export const externalRefs = (plan, nodes) => [...new Set([...nodes].flatMap((n) => n.depends).filter((d) => splitRef(plan, d)))].sort(idCompare);

// --- the links and facts of this machine -----------------------------------------------------------------------------

function storePath(ctx) {
  const key = ctx.live ? ok(ctx.live.key) : planKey(ctx.dir);
  return key.ok ? ok(path.join(stateDir(ctx.env), `external-${key.value}.json`)) : key;
}

function readStore(ctx) {
  const at = storePath(ctx);
  if (!at.ok) return at;
  const read = attempt(() => JSON.parse(fs.readFileSync(at.value, 'utf8')));
  const value = read.ok && read.value !== null && typeof read.value === 'object' ? read.value : {};
  return ok({ file: at.value, links: { ...value.links }, facts: { ...value.facts } });
}

const writeStore = ({ file, links, facts }) => {
  const made = attempt(() => fs.mkdirSync(path.dirname(file), { recursive: true }));
  return made.ok ? commitChanges([{ file, content: `${JSON.stringify({ links, facts })}\n` }]) : made;
};

// --- reading another plan --------------------------------------------------------------------------------------------

/** Strict reading of the files of another plan into the facts this tool keeps. */
function parsePlan(planText, files, at) {
  const json = (text) => attempt(() => JSON.parse(text.replace(/^\uFEFF/, '')));
  const doc = json(planText);
  if (!doc.ok || validatePlanDoc(doc.value).length) return err('its plan.json is not a plan this version can read');
  const plan = renamePlanRepos(doc.value);
  const nodes = [];
  const raw = new Map();
  for (const text of files) {
    const read = json(text);
    if (!read.ok || validateNode(read.value, plan.schema).length) return err('one of its node files cannot be read');
    const n = renameNodeRepos(read.value);
    if (raw.has(n.id)) return err('the other plan lists a node twice');
    raw.set(n.id, n);
    const d = Object.hasOwn(plan.delivery ?? {}, n.id) ? plan.delivery[n.id] : null;
    nodes.push({
      id: n.id, title: clean(n.title, 200), status: n.status, aliases: n.aliases.filter((a) => ID_RE.test(a)),
      prs: n.prs.filter((r) => REF_RE.test(r)), depends: n.depends.filter((x) => x.length <= 120),
      acceptance: n.acceptance.map((a) => ({ done: a.done, ...(a.unmet ? { unmet: 'recorded' } : {}) })),
      delivery: d && {
        ...(d.prs ? { prs: d.prs } : {}), ...(d.titleUncovered ? { titleUncovered: 'recorded' } : {}),
        ...(d.reverts ? { reverts: d.reverts.map((r) => ({ by: clean(r.by, 200), ...(SHA_RE.test(r.sha ?? '') ? { sha: r.sha } : {}) })) } : {}),
      },
    });
  }
  const moved = plan.moves.map((m) => ({ ids: [m.id, ...(m.aliases ?? [])], ref: clean(m.ref, 100) }));
  const declared = plan.externalPlans ?? {};
  const { edges, blocked } = buildSchedule(plan, raw);
  const schedule = { edges: [...edges], blocked: [...blocked] };
  return ok({ ...at, nodes, moved, externalPlans: declared, schedule });
}

/** The plan at the counted branch of a linked checkout: the remote-tracking branch, else the local one. */
function fromCheckout(checkout, decl, now) {
  const refs = [`refs/remotes/origin/${decl.branch}`, `refs/heads/${decl.branch}`];
  const found = refs.map((ref) => readGit(checkout, 'rev-parse', '--verify', '--quiet', `${ref}^{commit}`)).find((r) => r.ok && SHA_RE.test(r.value));
  if (!found) return err(`the linked checkout has no branch ${decl.branch}`);
  const commit = found.value;
  const folder = decl.path === '.' ? '' : `${decl.path}/`;
  const list = readGit(checkout, 'ls-tree', '-r', '-l', '-z', '--full-tree', commit, '--', `${folder}plan.json`, `${folder}nodes`);
  if (!list.ok) return err(`git cannot list the plan: ${list.error}`);
  const entries = list.value.split('\0').flatMap((line) => {
    const m = /^100(?:644|755) blob ([0-9a-f]+) +(\d+)\t(.*)$/s.exec(line);
    return m ? [{ sha: m[1], size: Number(m[2]), name: m[3].slice(folder.length) }] : [];
  });
  const planEntry = entries.find((e) => e.name === 'plan.json');
  const nodeEntries = entries.filter((e) => /^nodes\/[^/]+\.json$/.test(e.name));
  if (!planEntry) return err(`${decl.branch} has no plan.json in ${decl.path}`);
  const wanted = [planEntry, ...nodeEntries];
  if (nodeEntries.length > MAX_NODES || planEntry.size > MAX_PLAN_FILE || nodeEntries.some((e) => e.size > MAX_FILE) || wanted.reduce((t, e) => t + e.size, 0) > MAX_TOTAL) return err('the plan is larger than this tool reads');
  const blobs = readWith(checkout, { input: wanted.map((e) => `${e.sha}\n`).join(''), isBytes: true }, 'cat-file', '--batch');
  if (!blobs.ok) return err(`git cannot read the plan: ${blobs.error}`);
  const texts = [];
  let at = 0;
  for (const e of wanted) {
    const head = blobs.value.indexOf(10, at) + 1;
    if (head === 0 || head + e.size > blobs.value.length) return err('git returned a part of the plan only');
    texts.push(blobs.value.toString('utf8', head, head + e.size));
    at = head + e.size + 1;
  }
  const dated = readGit(checkout, 'show', '-s', '--format=%cI', commit);
  return parsePlan(texts[0], texts.slice(1), { commit, committedAt: dated.ok ? dated.value : '', readAt: now.toISOString(), fromLink: true });
}

const QUERY = `query($owner:String!,$name:String!,$plan:String!,$nodes:String!){repository(owner:$owner,name:$name){
plan:object(expression:$plan){... on Blob{text byteSize isTruncated}}
nodes:object(expression:$nodes){... on Tree{entries{name object{... on Blob{text byteSize isTruncated}}}}}}}`;
const HEAD_QUERY = 'query($owner:String!,$name:String!,$ref:String!){repository(owner:$owner,name:$name){ref(qualifiedName:$ref){target{... on Commit{oid committedDate}}}}}';

/** The same through gh: two requests, both built from this plan's own settings and a commit ID. */
function fromGitHub(run, decl, now) {
  const [owner, name] = decl.repo.split('/');
  const ask = (query, vars) => {
    const out = run(['api', 'graphql', ...Object.entries({ query, owner, name, ...vars }).flatMap(([k, v]) => ['-f', `${k}=${v}`])]);
    if (!out.ok) return err(clean(out.error, 200));
    const data = attempt(() => JSON.parse(out.value).data.repository);
    return data.ok && data.value ? data : err('GitHub returned no repository');
  };
  const head = ask(HEAD_QUERY, { ref: `refs/heads/${decl.branch}` });
  if (!head.ok) return head;
  const { oid, committedDate } = head.value.ref?.target ?? {};
  if (!SHA_RE.test(oid ?? '')) return err(`${decl.repo} has no branch ${decl.branch}`);
  const folder = decl.path === '.' ? '' : `${decl.path}/`;
  const read = ask(QUERY, { plan: `${oid}:${folder}plan.json`, nodes: `${oid}:${folder}nodes` });
  if (!read.ok) return read;
  const whole = (b, max) => b && typeof b.text === 'string' && !b.isTruncated && b.byteSize <= max;
  const entries = (read.value.nodes?.entries ?? []).filter((e) => e.name.endsWith('.json'));
  if (!read.value.plan) return err(`${decl.branch} has no plan.json in ${decl.path}`);
  if (entries.length > MAX_NODES || !whole(read.value.plan, MAX_PLAN_FILE) || !entries.every((e) => whole(e.object, MAX_FILE))) return err('the plan is larger than this tool reads');
  return parsePlan(read.value.plan.text, entries.map((e) => e.object.text), { commit: oid, committedAt: String(committedDate ?? ''), readAt: now.toISOString() });
}

/** The facts of one declared plan: from its linked checkout, else what `external refresh` stored. */
function sourceOf(ctx, store, name) {
  const decl = ctx.plan.externalPlans[name];
  const stored = store.facts[name];
  const link = store.links[name];
  const linked = link && sameDecl(link.decl, decl) ? link.path : null;
  const kept = stored && sameDecl(stored.decl, decl) && Array.isArray(stored.nodes) ? stored : null;
  let live = null;
  if (linked) {
    const origin = originOf(linked, decl);
    live = origin.ok ? fromCheckout(linked, decl, ctx.now) : origin;
    if (live.ok) return ok({ ...live.value, live: true, unchecked: origin.value.unchecked });
  }
  if (kept) return ok({ ...kept, note: live ? `plan ${name}: ${live.error}; stored facts are used` : '' });
  if (live) return err(live.error);
  if (link || stored) return err(`the link or stored facts of ${name} were made for another declaration; run external link ${name} <checkout> or external refresh ${name}`);
  return err(`no facts yet; run external link ${name} <checkout> or external refresh ${name}`);
}

/** "facts of engine read 3 days ago" for stored facts older than a day. */
const oldNote = (name, source, now) => (now.getTime() - Date.parse(source.readAt) > OLD_MS ? `the facts of plan ${name} are old: read ${age(source.readAt, now)}; run external refresh ${name}` : null);

/**
 * What this plan's references to other plans mean now:
 *   nodes     Map ref -> a stand-in node that the rules for a local dependency can judge (only when the other node is known)
 *   delivery  what the other plan confirmed, under the same keys
 *   why       Map ref -> why nothing is known
 *   info      Map ref -> { ref, plan, id, title, status, facts, renamed }
 */
export function resolveExternal(ctx, plan, nodes) {
  const out = { nodes: new Map(), delivery: {}, why: new Map(), info: new Map(), notes: [], sources: new Map() };
  const local = [...nodes];
  const refs = externalRefs(plan, local);
  if (!refs.length) return out;
  loadLinkedSources(ctx, plan, refs, out);
  for (const ref of refs) {
    const { name, id } = splitRef(plan, ref);
    const source = out.sources.get(name);
    const seen = { ref, plan: name, id, title: '', status: 'unknown', facts: '', renamed: '' };
    out.info.set(ref, seen);
    if (!source.ok) { out.why.set(ref, source.error); continue; }
    seen.facts = factsText(source.value, ctx.now);
    const node = source.value.nodes.find((n) => n.id === id) ?? source.value.nodes.find((n) => n.aliases.includes(id));
    if (!node) {
      const move = source.value.moved.find((m) => m.ids.includes(id));
      out.why.set(ref, move ? `${id} moved to ${move.ref} in plan ${name}` : `plan ${name} has no node ${id}`);
      continue;
    }
    if (node.id !== id) seen.renamed = `${name}:${id} is now ${name}:${node.id}`;
    Object.assign(seen, { title: clean(node.title, 200), status: STATUSES.includes(node.status) ? node.status : 'unknown' });
    const repo = plan.externalPlans[name].repo;
    out.nodes.set(ref, { id: ref, title: seen.title, status: seen.status, group: '', kind: 'input', repos: [repo], prs: node.prs, acceptance: node.acceptance, depends: [], paths: [] });
    if (node.delivery) out.delivery[ref] = node.delivery;
  }
  out.self = selfAddress(ctx);
  out.scheduleLinks = linkedSchedule(out.self, plan, local, out);
  for (const ref of refs) {
    const problem = out.scheduleLinks.blockers.get(out.scheduleLinks.canonical(ref));
    if (!problem) continue;
    out.why.set(ref, problem.message);
    out.nodes.delete(ref);
  }
  return out;
}

/** Keys of the other repositories whose GitHub facts the rules may need. */
export const externalRepoNames = (plan) => Object.values(plan.externalPlans ?? {}).map((d) => d.repo).filter((r) => repoKey(plan, r));

/** One line about a dependency on another plan. */
export const describeRef = (e) => `${e.ref}${e.title ? ` "${e.title}"` : ''} (plan ${e.plan}, ${e.status}${e.facts ? `, facts ${e.facts}` : ''})`;

// --- check -----------------------------------------------------------------------------------------------------------

/** Counted branch and repository identity of the current plan, when available. */
function selfAddress({ dir, live }) {
  const url = git(dir, 'config', '--get', 'remote.origin.url');
  const prefix = git(dir, 'rev-parse', '--show-prefix');
  const ref = live?.base ? null : git(dir, 'symbolic-ref', '--quiet', 'HEAD').value;
  const branch = live?.base ?? (ref?.startsWith('refs/heads/') ? ref.slice('refs/heads/'.length) : null);
  if (!url.ok || !prefix.ok || !branch) return null;
  return { home: normalUrl(url.value), inside: prefix.value.replace(/\/+$/, '') || '.', branch };
}

const isReturnEdge = (decl, self) => self && typeof decl?.repo === 'string' && self.home === `github.com/${decl.repo.toLowerCase()}` &&
  decl.path === self.inside && decl.branch === self.branch;

const qualified = (name, id) => `${name}:${id}`;
const resolveIn = (list, id) => list.find((node) => node.id === id)?.id ?? list.find((node) => node.aliases.includes(id))?.id;

function sourceEdges(source) {
  // Facts recorded by earlier tools carry plain dependency edges only.
  if (!Array.isArray(source.schedule?.edges)) {
    return source.nodes.map(({ id, depends }) => [id, depends.map((to) => ({ to }))]);
  }
  return source.schedule.edges;
}

function loadLinkedSources(ctx, plan, refs, outside) {
  const store = readStore(ctx);
  const pending = new Set(refs.map((ref) => splitRef(plan, ref).name));
  for (const name of pending) {
    const source = store.ok ? sourceOf({ ...ctx, plan }, store.value, name) : store;
    outside.sources.set(name, source);
    if (!source.ok) continue;
    const notes = [source.value.note, source.value.unchecked && `plan ${name}: ${source.value.unchecked}`, oldNote(name, source.value, ctx.now)];
    outside.notes.push(...notes.filter(Boolean));
    for (const [, edges] of sourceEdges(source.value)) {
      for (const { to } of edges) {
        const at = splitRef(source.value, to);
        const next = at && declaredAs(plan, source.value.externalPlans[at.name]);
        if (next) pending.add(next);
      }
    }
  }
}

/** Namespace the edges of already known plans and connect their declared return edges to this plan. */
function linkedSchedule(self, plan, local, outside) {
  const edges = new Map();
  const blockers = new Map();
  const inPlan = (name, id) => {
    const source = outside.sources.get(name);
    return source?.ok ? qualified(name, resolveIn(source.value.nodes, id) ?? id) : qualified(name, id);
  };
  const canonical = (id) => {
    const at = splitRef(plan, id);
    return at ? inPlan(at.name, at.id) : id;
  };
  for (const [name, source] of outside.sources) {
    if (!source.ok) continue;
    const targetOf = (id) => {
      const at = splitRef(source.value, id);
      if (!at) return inPlan(name, id);
      const decl = source.value.externalPlans[at.name];
      if (isReturnEdge(decl, self)) return resolveIn(local, at.id);
      const other = declaredAs(plan, decl);
      return other && inPlan(other, at.id);
    };
    for (const [id, outgoing] of sourceEdges(source.value)) {
      edges.set(qualified(name, id), outgoing.flatMap((edge) => {
        const to = targetOf(edge.to);
        return to ? [{ ...edge, to }] : [];
      }));
    }
    for (const [id, issue] of source.value.schedule?.blocked ?? []) {
      const origin = qualified(name, id);
      blockers.set(origin, { ...issue, id: origin, message: `${name}: ${issue.message}`, path: issue.path.map((part) => qualified(name, part)) });
    }
  }
  return { edges, canonical, blockers };
}

/** Solve the schedule with edge facts from linked plans already available locally. */
export function scheduleWithLinks(ctx, { plan, nodes }, outside = resolveExternal(ctx, plan, nodes.values())) {
  const links = outside.sources.size ? linkedSchedule(outside.self, plan, [...nodes.values()], outside) : undefined;
  return buildSchedule(plan, nodes, links);
}

/** Findings from an already-resolved linked snapshot and its structural schedule. */
export function linkedFindings(nodeList, outside, schedule) {
  if (!outside) return [];
  const out = [];
  for (const [ref, e] of outside.info) {
    const source = outside.sources.get(e.plan);
    const by = nodeList.filter((n) => n.depends.includes(ref)).map((n) => n.id).join(', ');
    if (!source.ok) out.push({ level: 'warning', code: 'external-unknown', message: `${by} depends on ${ref}, which cannot be checked: ${source.error}` });
    else if (!outside.nodes.has(ref)) out.push({ level: 'error', code: 'external-missing', message: `${by} depends on ${ref}: ${outside.why.get(ref)}` });
    else if (e.renamed) out.push({ level: 'warning', code: 'external-alias', message: e.renamed });
  }
  out.push(...schedule.findings.filter(({ code }) => code === 'external-cycle'));
  return out;
}

/** Findings of `check` about other plans; checkPlan has already refused undeclared names. */
export function externalFindings(ctx, plan, nodeList) {
  if (!Object.keys(plan.externalPlans ?? {}).length || externalProblems(plan.externalPlans).length) return [];
  const nodes = new Map(nodeList.map((n) => [n.id, n]));
  const outside = resolveExternal(ctx, plan, nodes.values());
  return linkedFindings(nodeList, outside, scheduleWithLinks(ctx, { plan, nodes }, outside));
}

// --- the command -----------------------------------------------------------------------------------------------------

const USAGE = 'usage: external add <name> --repo <owner/name> --path <folder> [--branch main] | external remove <name> | external list | external link <name> <checkout> | external refresh [<name>]';
const last = (f, k) => f[k]?.at(-1);

function add(ctx, name, f) {
  if (!NAME_RE.test(name ?? '')) return usageErr('a name is lower-case letters, digits and hyphens');
  if (!last(f, 'repo') || !last(f, 'path')) return usageErr('external add needs --repo <owner/name> and --path <folder of the plan>');
  const decl = { repo: last(f, 'repo'), path: last(f, 'path').replace(/(?<=.)\/$/, ''), branch: last(f, 'branch') ?? 'main' };
  const wrong = externalProblems({ [name]: decl })[0];
  if (wrong) return err(wrong);
  return editing(ctx, (s) => {
    if (Object.hasOwn(s.plan.externalPlans ?? {}, name)) return err(`${name} is already declared; remove it first`);
    const clash = namesIn(s).find((x) => x.startsWith(`${name}:`));
    if (clash) return err(`${clash} is already in this plan, and declaring ${name} would turn it into a reference to the other plan; choose another name`);
    s.plan.externalPlans = { ...s.plan.externalPlans, [name]: decl };
    return ok({ text: `declared plan ${name}: ${decl.repo}, folder ${decl.path}, branch ${decl.branch}`, data: { name, ...decl } });
  });
}

const remove = (ctx, name) => editing(ctx, (s) => {
  if (!Object.hasOwn(s.plan.externalPlans ?? {}, name)) return err(`no other plan ${name}`);
  const users = [...s.nodes.values()].filter((n) => n.depends.some((d) => d.startsWith(`${name}:`))).map((n) => n.id).sort(idCompare);
  if (users.length) return err(`${users.join(', ')} still depend${users.length === 1 ? 's' : ''} on ${name}; remove those dependencies first`);
  const { [name]: _gone, ...rest } = s.plan.externalPlans;
  if (Object.keys(rest).length) s.plan.externalPlans = rest; else delete s.plan.externalPlans;
  return ok({ text: `removed ${name}`, data: { removed: name } });
});

function list(ctx, plan) {
  const store = readStore(ctx);
  if (!store.ok) return store;
  const rows = Object.entries(plan.externalPlans ?? {}).sort(([a], [b]) => idCompare(a, b)).map(([name, d]) => {
    const source = sourceOf({ ...ctx, plan }, store.value, name);
    const facts = source.ok ? `${source.value.nodes.length} node(s) at ${source.value.commit.slice(0, 12)}, ${factsText(source.value, ctx.now)}` : source.error;
    const at = store.value.links[name];
    return { name, ...d, link: at && sameDecl(at.decl, d) ? at.path : '', facts };
  });
  const text = rows.map((r) => `${r.name}  ${r.repo}  ${r.path}  ${r.branch}  ${r.link ? 'linked' : 'not linked'}  ${r.facts}`).join('\n');
  return ok({ text: text || 'no other plans', data: rows });
}

function link(ctx, plan, name, checkout) {
  const decl = plan.externalPlans?.[name];
  if (!decl) return err(`no other plan ${name}; declare it with external add`);
  if (!checkout) return usageErr('external link needs the folder of a checkout');
  const folder = path.resolve(ctx.cwd, checkout);
  const top = git(folder, 'rev-parse', '--git-dir');
  if (!top.ok) return err(`${folder} is not a Git checkout`);
  const origin = originOf(folder, decl);
  if (!origin.ok) return origin;
  const store = readStore(ctx);
  if (!store.ok) return store;
  const real = realPath(folder);
  store.value.links[name] = { path: real, decl };
  const saved = writeStore(store.value);
  return saved.ok ? ok({ text: `linked ${name} to ${real} (on this machine only)`, data: { name, checkout: real }, notes: origin.value.unchecked ? [`warning: ${origin.value.unchecked}`] : [] }) : saved;
}

function refresh(ctx, plan, only) {
  const declared = plan.externalPlans ?? {};
  if (only && !declared[only]) return err(`no other plan ${only}; declare it with external add`);
  const store = readStore(ctx);
  if (!store.ok) return store;
  const lines = [];
  const data = [];
  for (const name of only ? [only] : Object.keys(declared).sort(idCompare)) {
    const decl = declared[name];
    const at = store.value.links[name];
    let read;
    if (at && sameDecl(at.decl, decl)) {
      const origin = originOf(at.path, decl);
      read = origin.ok ? fromCheckout(at.path, decl, ctx.now) : origin;
    } else read = fromGitHub(ctx.github ?? runGh, decl, ctx.now);
    if (read.ok) store.value.facts[name] = { ...read.value, decl };
    lines.push(read.ok ? `${name}: ${read.value.nodes.length} node(s) at ${read.value.commit.slice(0, 12)}` : `${name}: not read: ${read.error}`);
    data.push({ name, ok: read.ok, ...(read.ok ? { nodes: read.value.nodes.length, commit: read.value.commit } : { error: read.error }) });
  }
  const saved = writeStore(store.value);
  if (!saved.ok) return saved;
  return ok({ text: lines.join('\n') || 'no other plans', data, code: data.every((d) => d.ok) ? 0 : 1 });
}

export function externalCommand(ctx, [, action, name, checkout], f) {
  if (action !== 'add' && ['repo', 'path', 'branch'].some((k) => f[k])) return usageErr('--repo, --path and --branch go with external add');
  if (action === 'add') return add(ctx, name, f);
  if (action === 'remove') return name ? remove(ctx, name) : usageErr(USAGE);
  if (action === 'list') return reading(ctx, ({ plan }) => list(ctx, plan));
  if (action === 'link') return reading(ctx, ({ plan }) => link(ctx, plan, name, checkout));
  if (action === 'refresh') return reading(ctx, ({ plan }) => refresh(ctx, plan, name));
  return usageErr(USAGE);
}
export { howToDeclare, looksExternal };

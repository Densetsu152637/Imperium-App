// The commands that connect the plan with GitHub: sync, complete, accept, and the facts that `ready` uses.
// GitHub is asked before the plan lock is taken. Without --apply no plan file changes; the facts cache always may.
import fs from 'node:fs';
import { complete, accept } from './accept.mjs';
import { activeClaims, membersOfClaim } from './claims.mjs';
import { membersOf } from './forest.mjs';
import { REF_RE } from './schema.mjs';
import { acceptHistory, cacheDir, journalFile, openPullFiles, readFacts, refreshRepo, writeRepoFacts } from './facts.mjs';
import { connect, RUN_SECONDS, runGh, stopsEverything } from './github.mjs';
import { readyNodes } from './graph.mjs';
import { openJournal } from './journal.mjs';
import { logRevision } from './ops.mjs';
import { isListed, readPolicy } from './policy.mjs';
import { canonicalRepo, githubRepo, nodeRepoKeys, parseRef, repoKey } from './repos.mjs';
import { attempt, err, idCompare, ok, uniqSorted, usageErr } from './result.mjs';
import { externalRefs, externalRepoNames, resolveExternal, scheduleWithLinks } from './external.mjs';
import { editing, reading } from './snapshot.mjs';
import { annotate, mayRecord, nextStatus, stageOf } from './stages.mjs';
import { planKey, stateDir, withStore } from './state.mjs';
import { nodeFile, planPaths, planRevision, stringify } from './store.mjs';
import { age, clean } from './text.mjs';
import { deliveryOf, openReverts, setProblem, startable, usable } from './usable.mjs';

/** The group of a pair whose shared files are unknown, because one side changes more files than GitHub lists. */
const UNLISTED = '(more files than GitHub lists)';
const last = (f, k) => f[k]?.at(-1);
const csv = (list = []) => list.flatMap((v) => v.split(',')).map((x) => x.trim()).filter(Boolean);

/** GitHub names of all repositories the plan uses, by key; and the names that have no owner/name form. */
function planRepos({ plan, nodes }, policy) {
  const named = [...nodes.values()].flatMap((n) => [...n.repos, ...n.prs.map((r) => r.slice(0, r.lastIndexOf('#')))]);
  const found = new Map(uniqSorted(named).filter((r) => repoKey(plan, r)).map((r) => [repoKey(plan, r), githubRepo(plan, r)]));
  for (const key of policy.bases.keys()) if (!found.has(key)) found.set(key, key);
  for (const r of externalRepoNames(plan)) if (!found.has(repoKey(plan, r))) found.set(repoKey(plan, r), githubRepo(plan, r));
  return { found, unresolved: uniqSorted([...nodes.values()].flatMap((n) => nodeRepoKeys(plan, n).unresolved.map((r) => canonicalRepo(plan, r)))) };
}

/**
 * The active claims of the plan: Map<id, claim>. Most plans have no store, and then nothing is asked. When nobody can say
 * which store is the plan's, reading goes on without claims, and `isUnsure` keeps sync from writing.
 */
function heldNodes(ctx) {
  const any = attempt(() => fs.readdirSync(stateDir(ctx.env)).some((f) => f.endsWith('.sqlite')));
  if (!any.ok || !any.value) return ok(new Map());
  const key = ctx.live ? ok(ctx.live.key) : planKey(ctx.dir);
  if (!key.ok) return ok(Object.assign(new Map(), { isUnsure: key.error }));
  const claims = withStore(ctx.env, key.value, (db) => ok(activeClaims(db)));
  return claims.ok ? ok(new Map((claims.value ?? []).flatMap((c) => membersOfClaim(c).map((id) => [id, c])))) : claims;
}

/** The cached facts and the policy for a plan state, with the owners of the pull requests worked out. */
export function known(ctx, state) {
  const policy = readPolicy(ctx.dir, state.plan);
  if (!policy.ok) return policy;
  const repos = planRepos(state, policy.value);
  const claims = heldNodes(ctx);
  if (!claims.ok) return claims;
  const { facts, matches } = annotate(state, readFacts(cacheDir(ctx.env), [...repos.found.keys()]), claims.value);
  if (externalRefs(state.plan, state.nodes.values()).length) facts.external = resolveExternal(ctx, state.plan, state.nodes.values());
  return ok({ policy: policy.value, facts, matches, repos, claims: claims.value });
}

/** What one repository's refresh has to cover, worked out from the plan. Only numbers leave this function for a request. */
function needOf({ plan, nodes }, policy, key, name, releases) {
  const all = [...nodes.values()];
  const here = (n) => n.prs.map((r) => parseRef(plan, r)).filter((r) => r.repo === key).map((r) => r.number);
  const isOpen = (n) => n.status !== 'done';
  const watched = new Set(all.filter(isOpen).flatMap((n) => [n, ...n.depends.map((d) => nodes.get(d)).filter(Boolean)]).flatMap(here));
  const placed = new Set(all.filter((n) => isOpen(n) || deliveryOf(plan, n.id).prs).flatMap(here));
  return {
    name, recorded: [...new Set(all.flatMap(here))].sort((a, b) => a - b),
    isBase: (branch) => isListed(policy, key, branch),
    confirmable: (pull) => placed.has(pull.number),
    oldest: (pulls) => [...watched].map((n) => pulls[n]?.mergedAt).filter(Boolean).sort()[0] ?? null,
    released: releases || [...policy.consumes.values()].some((m) => m.get(key) === 'release'),
  };
}

/** Lines about a running sync: one when a repository starts and ends, and one every few seconds in between. */
function progressOf(ctx, total) {
  const say = ctx.progress ?? (() => {});
  const clock = ctx.clock ?? Date.now;
  const start = clock();
  let current = '';
  let spoke = start;
  const tell = (text) => { spoke = clock(); say(`${text} (${Math.round((clock() - start) / 1000)} s)`); };
  return {
    begin(name, i) { current = `[${i + 1}/${total}] ${name}`; tell(`${current}: reading`); },
    onRequest(count) { if (current && clock() - spoke >= 5000) tell(`${current}: still reading, ${count} requests so far`); },
    end(text) { tell(`${current}: ${text}`); },
  };
}

/** Read one repository. An earlier run that was cut off is finished first; then what changed since is read as usual. */
function readRepo(ctx, client, key, before, need) {
  const file = journalFile(cacheDir(ctx.env), key);
  const journal = openJournal(file, ctx.now);
  client.keepIn(journal);
  const read = refreshRepo(client, before, need, new Date(journal.startedAt));
  client.keepIn(null);
  if (!read.ok) return read;
  const facts = journal.replayed() ? refreshRepo(client, read.value, need, ctx.now) : ok({ ...read.value, fetchedAt: ctx.now.toISOString() });
  // Even when only the second read failed, the first is whole; it keeps the time at which it began.
  const saved = writeRepoFacts(cacheDir(ctx.env), key, facts.ok ? facts.value : read.value);
  if (!saved.ok) return { ...err(`the facts cache: ${saved.error}`), kind: 'cache' };
  journal.close();
  return facts;
}

/** Refresh each repository; one that fails keeps its old facts. Returns [{ key, name, ok, kind, error, fetchedAt }]. */
function refreshAll(ctx, state, { policy, facts, repos }, only, seconds, releases) {
  const wanted = [...repos.found].filter(([key]) => !only || only.includes(key));
  if (wanted.length === 0) return [];
  const progress = progressOf(ctx, wanted.length);
  const client = connect(ctx.github ?? runGh, { seconds, clock: ctx.clock, onRequest: progress.onRequest });
  let stopped = client.ok ? null : client;
  return wanted.map(([key, name], i) => {
    const before = facts.repos[key];
    const entry = { key, name, fetchedAt: before?.fetchedAt ?? null };
    if (stopped) return { ...entry, ok: false, kind: stopped.kind, error: stopped.error };
    const asked = client.value.requests();
    progress.begin(name, i);
    // The nodes of other plans that this one waits for: only their pull request numbers go into a request.
    const outside = facts.external;
    const all = outside?.nodes.size ? { plan: { ...state.plan, delivery: { ...state.plan.delivery, ...outside.delivery } }, nodes: new Map([...state.nodes, ...outside.nodes]) } : state;
    const need = needOf(all, policy, key, name, releases);
    const read = readRepo(ctx, client.value, key, before, need);
    const requests = client.value.requests() - asked;
    progress.end(read.ok ? `${Object.keys(read.value.pulls).length} pull requests known, ${need.recorded.length} recorded in the plan, ${requests} requests` : read.error);
    if (!read.ok && stopsEverything(read.kind)) stopped = read;
    return read.ok ? { ...entry, ok: true, requests, fetchedAt: read.value.fetchedAt } : { ...entry, ok: false, requests, kind: read.kind, error: read.error };
  });
}

/** Pairs of open pull requests of different nodes that change the same file outside the hot paths: [{ repo, refs, nodes, files }]. */
function overlapsIn(facts, policy, repo) {
  const isHot = (file) => policy.hot.some((h) => h.repo === repo && (file === h.path || file.startsWith(`${h.path.replace(/\/+$/, '')}/`)));
  const pulls = openPullFiles(facts, repo).filter((p) => p.node).map((p) => ({ ...p, files: new Set(p.files.filter((f) => !isHot(f))) }));
  return pulls.flatMap((a, i) => pulls.slice(i + 1).flatMap((b) => {
    const files = [...a.files].filter((f) => b.files.has(f)).sort();
    if (a.nodes.some((id) => b.nodes.includes(id)) || (!files.length && !a.wholeRepo && !b.wholeRepo)) return [];
    return [{ repo: facts.repos[repo].name, refs: [a.ref, b.ref], nodes: [a.node, b.node], files }];
  }));
}

/** How many of those pairs meet in each top folder (or file) of a repository, most first. A pair counts once per group. */
function overlapGroups(pairs) {
  const counts = new Map();
  for (const { repo, files } of pairs) {
    for (const group of new Set(files.length ? files.map((f) => f.split('/')[0]) : [UNLISTED])) {
      const key = JSON.stringify([repo, group]);
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  return [...counts].map(([key, n]) => ({ repo: JSON.parse(key)[0], group: JSON.parse(key)[1], pairs: n }))
    .sort((a, b) => b.pairs - a.pairs || idCompare(a.repo, b.repo) || idCompare(a.group, b.group));
}

/** Everything root should look at that changes nothing by itself: [{ kind, nodes, text }]. */
function attentionFor({ plan, nodes }, facts, matches) {
  const perNode = [...nodes.values()].flatMap((n) => {
    const m = matches.byNode.get(n.id);
    const late = n.status === 'done' && deliveryOf(plan, n.id).prs ? setProblem(plan, n, facts) : '';
    return [
      ...openReverts(plan, n, facts).map((r) => ({ kind: 'revert-suspected', nodes: [n.id], text: `${r.by} says it reverts ${r.ref}` })),
      ...m.foreign.map((f) => ({ kind: 'foreign', nodes: [n.id], text: `${f.ref} is recorded but cannot count: ${f.why}` })),
      ...m.missing.map((ref) => ({ kind: 'unknown-pr', nodes: [n.id], text: `${ref} is recorded, but GitHub shows no such pull request` })),
      ...(n.status === 'done' && m.matched.length ? [{ kind: 'late-pr', nodes: [n.id], text: `${m.matched.map((x) => x.ref).join(', ')} matches this finished node but is not recorded` }] : late ? [{ kind: 'late-pr', nodes: [n.id], text: late }] : []),
    ];
  });
  const perRepo = Object.values(facts.repos).flatMap((repo) => Object.entries(repo.bases).filter(([, b]) => !b.complete).map(([branch, b]) => ({ kind: 'history-incomplete', nodes: [], text: `${branch} of ${repo.name}: ${b.reason}; look for reverts, then run sync --accept-history ${repo.name} ${branch}` })));
  return [...perNode, ...perRepo];
}

/** Recorded pull requests that cannot count for their node, by cause, and the names that an alias would explain. */
function uncountedIn(matches, unresolved) {
  const all = [...matches.byNode.values()];
  const foreign = (cause) => new Set(all.flatMap((m) => m.foreign.filter((f) => f.cause === cause).map((f) => f.ref))).size;
  const [repository, author, missing] = [foreign('repository'), foreign('author'), new Set(all.flatMap((m) => m.missing)).size];
  return { total: repository + author + missing, repository, author, missing, undeclared: unresolved };
}

/** The last lines of a report when recorded pull requests cannot count: how many, why, and what to do. */
function uncountedLines({ total, repository, author, missing, undeclared }) {
  if (total === 0) return [];
  const causes = [
    repository ? `${repository} in a repository that their node does not name` : '',
    author ? `${author} from a fork or someone who may not push` : '', missing ? `${missing} unknown to GitHub` : '',
  ].filter(Boolean).join(', ');
  const advice = undeclared.length ? `Declare what these names mean: ${undeclared.map((n) => clean(n)).join(', ')}. Use repo alias <owner/repo> <name>.` : 'Set the repos of those nodes.';
  return [`WARNING: ${total} recorded pull request(s) cannot count, so sync says too little about their nodes: ${causes}.`, ...(repository ? [advice] : [])];
}

/** Compare plan and facts: stages, and the records and moves that `--apply` would write. Nodes of unread repositories stay as they are. */
function compare(state, { facts, policy, matches, claims }, fresh) {
  const { plan, nodes } = state;
  const stages = [...nodes.values()].sort((a, b) => idCompare(a.id, b.id)).map((n) => {
    const m = matches.byNode.get(n.id);
    const verdict = usable(plan, n, facts, policy);
    const stage = stageOf(plan, n, m, facts, verdict.ok);
    const touched = [...nodeRepoKeys(plan, n).keys, ...n.prs.map((r) => parseRef(plan, r).repo)];
    const isFresh = touched.length > 0 && touched.every((key) => fresh.has(key));
    return {
      id: n.id, stage, status: n.status, next: isFresh ? nextStatus(n, stage) : null, code: verdict.code, detail: verdict.detail,
      prs: [...m.recorded, ...m.matched].map((x) => x.ref), record: isFresh && mayRecord(n, claims) ? m.matched.map((x) => x.ref) : [],
      merged: m.recorded.length > 0 && m.recorded.every((x) => x.pull.state !== 'OPEN') && m.recorded.some((x) => x.pull.state === 'MERGED'),
    };
  });
  return { stages, findings: matches.findings, attention: attentionFor(state, facts, matches), overlaps: Object.keys(facts.repos).flatMap((repo) => overlapsIn(facts, policy, repo)) };
}

const hasProposal = (s) => s.next !== null || s.record.length > 0;

/**
 * Write the proposals into the plan as it is now. Other people may have edited it while GitHub answered, so each node is
 * checked under the lock: one that changed since `read`, or that would now get another proposal, is skipped and listed.
 * Returns { written, skipped, files }.
 */
function applyProposals(ctx, read, proposals, fresh) {
  return editing(ctx, (after) => {
    const now = known(ctx, after);
    if (!now.ok) return now;
    const current = new Map(compare(after, now.value, fresh).stages.map((s) => [s.id, s]));
    const same = (a, b) => stringify(a) === stringify(b);
    const reasonToSkip = (p) => {
      const node = after.nodes.get(p.id);
      if (!node) return 'it is no longer in the plan';
      if (!same(node, read.nodes.get(p.id))) return 'it changed while GitHub was read';
      const { next, record } = current.get(p.id);
      return same({ next, record }, { next: p.next, record: p.record }) ? '' : 'the plan changed around it while GitHub was read';
    };
    const judgedNow = proposals.map((p) => ({ p, why: reasonToSkip(p) }));
    const written = judgedNow.filter(({ why }) => !why).map(({ p }) => p);
    const skipped = judgedNow.filter(({ why }) => why).map(({ p, why }) => ({ id: p.id, why }));
    if (written.length === 0) return ok({ written, skipped, files: [] });
    for (const p of written) {
      const node = after.nodes.get(p.id);
      node.prs.push(...p.record);
      if (p.next) node.status = p.next;
    }
    const count = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;
    logRevision(after, ctx.now, 'sync', `recorded ${count(written.reduce((n, p) => n + p.record.length, 0), 'pull request')}, moved ${count(written.filter((p) => p.next).length, 'node')}`);
    return ok({ written, skipped, files: [...written.map((p) => nodeFile(ctx.dir, p.id)), planPaths(ctx.dir).plan] });
  });
}

const line = (label, id, text) => `${label.padEnd(9)} ${id ? `${id}  ` : ''}${clean(text, 400)}`;

function report(ctx, { repos, unresolved, stages, findings, attention, overlaps, uncounted, listOverlaps, applied, skipped, files, nodeRevisions = {}, revision }) {
  const left = new Set(skipped.map((s) => s.id));
  const proposals = stages.filter((s) => hasProposal(s) && !left.has(s.id));
  const groups = overlapGroups(overlaps);
  const waiting = stages.filter((s) => s.merged && s.status !== 'done' && s.code);
  const lines = [
    ...repos.map((r) => line(r.ok ? 'READ' : 'FAILED', '', r.ok ? r.name : `${r.name}: ${r.error}; ${r.fetchedAt ? `keeping facts from ${age(r.fetchedAt, ctx.now)}` : 'nothing is known about it'}`)),
    ...(unresolved.length ? [line('UNREAD', '', `not owner/name, so never asked for: ${unresolved.join(', ')} (declare with repo alias)`)] : []),
    ...proposals.flatMap((s) => [
      ...(s.record.length ? [line('RECORD', s.id, s.record.join(', '))] : []),
      ...(s.next ? [line('MOVE', s.id, `${s.status} -> ${s.next} (${s.stage}${s.prs.length ? `: ${s.prs.join(', ')}` : ''})`)] : []),
    ]),
    ...skipped.map((s) => line('SKIPPED', s.id, `${s.why}; run sync again`)),
    ...waiting.map((s) => line('MERGED', s.id, `${s.prs.join(', ')}, but not usable yet: ${s.detail} [${s.code}]`)),
    ...stages.filter((s) => s.stage === 'merged').map((s) => line('ACCEPT', s.id, `${s.prs.join(', ')} merged and confirmed; judge its checks with accept`)),
    ...findings.map((f) => line(f.kind === 'conflict' ? 'CONFLICT' : 'SUGGEST', f.nodes.join(', '), `${f.ref}: ${f.why}; title (data): "${clean(f.title)}"`)),
    ...attention.map((a) => line('ATTENTION', a.nodes.join(', '), `${a.kind}: ${a.text}`)),
    ...groups.map((g) => line('OVERLAP', '', `${g.pairs} pair(s) of open pull requests change the same files under ${g.group} of ${g.repo}`)),
    ...(listOverlaps ? overlaps.map((o) => line('PAIR', o.nodes.join(', '), `${o.refs.join(' and ')}: ${o.files.slice(0, 3).join(', ') || UNLISTED}${o.files.length > 3 ? ` and ${o.files.length - 3} more` : ''}`))
      : groups.length ? ['          sync --overlaps lists the pairs'] : []),
  ];
  const nothing = applied ? 'nothing to write; no plan file was changed' : 'nothing to write';
  const end = proposals.length === 0 ? nothing
    : applied ? `changed ${files.join(', ')}\nnew revision ${revision}`
      : `dry run: no plan file was changed. To write these ${proposals.length} node(s): sync --apply (to insist on exactly this plan, add --if-revision ${revision})`;
  return {
    text: [...lines, end, ...uncountedLines(uncounted)].join('\n'), code: repos.every((r) => r.ok) ? 0 : 1,
    data: { applied: applied && proposals.length > 0, revision, files, nodeRevisions, skipped, repositories: repos.map(({ key: _key, ...r }) => r), unresolved, uncounted, stages: stages.filter((s) => s.stage !== 'open' || s.prs.length).map(({ merged: _merged, ...s }) => s), findings: findings.map((f) => ({ ...f, title: clean(f.title) })), attention, overlaps: { groups, ...(listOverlaps ? { pairs: overlaps } : {}) } },
  };
}

function acceptGap(ctx, pos, name) {
  const branch = pos[1];
  if (!branch || pos.length !== 2) return usageErr('usage: sync --accept-history <owner/repo> <branch>');
  return reading(ctx, (state) => {
    const key = repoKey(state.plan, name);
    const repoFacts = key && readFacts(cacheDir(ctx.env), [key]).repos[key];
    if (!repoFacts) return err(`no facts about ${name}; run sync first`);
    const next = acceptHistory(repoFacts, branch);
    if (!next.ok) return next;
    const saved = writeRepoFacts(cacheDir(ctx.env), key, next.value);
    return saved.ok ? ok({ text: `accepted the history of ${branch} in ${repoFacts.name} as it is now`, data: { repository: repoFacts.name, branch } }) : saved;
  });
}

export function syncCommand(ctx, pos, f) {
  if (f['accept-history']) return f.apply || f['accept-history'].length > 1 ? usageErr('--accept-history takes one repository and stands alone') : acceptGap(ctx, pos, f['accept-history'][0]);
  if (pos.length > 1) return usageErr('sync takes no arguments');
  const start = reading(ctx, (state) => ok(state));
  if (!start.ok) return start;
  const state = start.value;
  const before = known(ctx, state);
  if (!before.ok) return before;
  if (f.apply && before.value.claims.isUnsure) return err(`nothing was written, because the claims of this plan cannot be read: ${before.value.claims.isUnsure}`);
  const only = f.repo?.map((r) => repoKey(state.plan, r) ?? r);
  const stranger = only?.find((key) => !before.value.repos.found.has(key));
  if (stranger) return err(`the plan uses no repository ${stranger}`);
  const seconds = f['max-seconds'] ? Number(last(f, 'max-seconds')) : RUN_SECONDS;
  if (!(seconds > 0)) return usageErr('--max-seconds needs a number above 0');
  const repos = refreshAll(ctx, state, before.value, only, seconds, f.releases);
  const now = known(ctx, state);
  if (!now.ok) return now;
  const fresh = new Set(repos.filter((r) => r.ok).map((r) => r.key));
  const result = compare(state, now.value, fresh);
  const proposals = result.stages.filter(hasProposal);
  const base = { ...result, repos, unresolved: now.value.repos.unresolved, uncounted: uncountedIn(now.value.matches, now.value.repos.unresolved), listOverlaps: f.overlaps === true, applied: f.apply === true, skipped: [], files: [], revision: planRevision(state) };
  if (!f.apply || proposals.length === 0) return ok(report(ctx, base));
  const saved = applyProposals(ctx, state, proposals, fresh);
  if (!saved.ok) return saved;
  const after = reading({ ...ctx, expected: undefined }, (s) => ok(planRevision(s)));
  return ok(report(ctx, { ...base, skipped: saved.value.skipped, files: saved.value.files, nodeRevisions: saved.value.nodeRevisions, revision: after.ok ? after.value : 'unknown (run revision)' }));
}

/** An edit that is judged with cached facts, and says how old they are. */
function judged(ctx, id, fn) {
  return editing(ctx, (state) => {
    const facts = known(ctx, state);
    if (!facts.ok) return facts;
    const done = fn(state, facts.value);
    if (!done.ok) return done;
    const node = state.nodes.get(id);
    const ages = [...new Set(node.prs.map((r) => parseRef(state.plan, r).repo))]
      .map((key) => facts.value.facts.repos[key]).filter(Boolean).map((r) => `${r.name} read ${age(r.fetchedAt, ctx.now)}`);
    return ok({ ...done.value, notes: [...(done.value.notes ?? []), ages.length ? `judged with stored facts: ${ages.join(', ')}` : 'judged without facts from GitHub; run sync'] });
  });
}

export function completeCommand(ctx, pos, f) {
  if (!f.prs && !f['revert-cleared']) return usageErr('complete needs --prs <owner/repo#N,...> or --revert-cleared <pull request or commit> --note <why>');
  if (f.prs && csv(f.prs).length === 0) return usageErr('--prs needs at least one pull request');
  if (f['revert-cleared']?.length > 1) return usageErr('clear one revert at a time');
  const forest = last(f, 'forest');
  if (forest !== undefined) return pos[1] || !f.prs || f['revert-cleared'] ? usageErr('usage: complete --forest <F> --prs <owner/repo#N,...>') : completeForest(ctx, forest, f);
  if (!pos[1]) return usageErr('complete needs a node ID or --forest <F>');
  return judged(ctx, pos[1], (s, k) => complete(s, pos[1], { prs: f.prs && csv(f.prs), revert: last(f, 'revert-cleared'), note: last(f, 'note') }, k.facts, ctx.now));
}

/** Record the pull requests on every open member of a forest, all of them in review, or on none. `accept` stays one node at a time. */
function completeForest(ctx, forest, f) {
  return editing(ctx, (state) => {
    const members = state.plan.forests && membersOf(state.plan, state.nodes).get(forest);
    if (!members) return err(`no forest ${forest}`);
    const open = members.filter((n) => n.status !== 'done');
    if (!open.length) return err(`forest ${forest} has no open member`);
    // A member that was never built must not count as delivered, or what depends on it is released.
    const unbuilt = open.filter((n) => n.status !== 'in review');
    if (unbuilt.length) return err(`nothing was recorded: every open member of ${forest} has to be in review, but ${unbuilt.map((n) => `${n.id} is ${n.status}`).join(', ')}`);
    const facts = known(ctx, state);
    if (!facts.ok) return facts;
    const texts = [];
    const notes = [];
    const prs = csv(f.prs);
    const bad = prs.find((ref) => !REF_RE.test(ref));
    if (bad) return usageErr(`${bad} is not a pull request reference (owner/repo#N)`);
    for (const node of open) {
      const { id } = node;
      node.prs.push(...prs.filter((ref) => !node.prs.includes(ref)));
      const done = complete(state, id, { prs, note: last(f, 'note') }, facts.value.facts, ctx.now);
      if (!done.ok) return done;
      texts.push(done.value.text);
      notes.push(...(done.value.notes ?? []));
    }
    return ok({ text: texts.join('\n'), data: { forest, nodes: open.map((n) => n.id) }, notes });
  });
}

export function acceptCommand(ctx, pos, f) {
  const covered = last(f, 'title-covered');
  if (!['yes', 'no'].includes(covered)) return usageErr('accept needs --title-covered yes|no');
  const input = { met: csv(f.met), unmet: f.unmet ?? [], covered: covered === 'yes', reason: last(f, 'reason'), guards: ctx.guards };
  return judged(ctx, pos[1], (s, k) => accept(s, pos[1], input, k.facts, k.policy, ctx.now));
}

/** Pending nodes held by a dependency on another plan that nobody can judge now, one line each. */
function unknownWaits(state, facts, policy) {
  const { why, nodes, delivery } = facts.external;
  const judged = { ...state.plan, delivery: { ...state.plan.delivery, ...delivery } };
  return [...state.nodes.values()].filter((n) => n.status === 'pending' && n.kind !== 'unrefined').sort((a, b) => idCompare(a.id, b.id)).flatMap((n) => [...n.depends].sort(idCompare).flatMap((d) => {
    const found = nodes.get(d);
    const verdict = found && usable(judged, found, facts, policy, n);
    const reason = why.get(d) ?? (verdict?.code === 'facts-unavailable' ? verdict.detail : null);
    return reason ? [`unknown, so not ready: ${n.id} waits for ${d}: ${reason}`] : [];
  }));
}

/** Pending nodes that may start, counting merged work that root confirmed: { rows, notes }. Uses stored facts only. */
export function readyWithFacts(ctx, state) {
  const read = known(ctx, state);
  if (!read.ok) return read;
  const { facts, policy } = read.value;
  const outside = facts.external;
  const judged = outside ? { ...state.plan, delivery: { ...state.plan.delivery, ...outside.delivery } } : state.plan;
  const isMet = (dep, node) => usable(judged, dep, facts, policy, node).ok;
  const schedule = scheduleWithLinks(ctx, state, outside);
  const judgedRows = readyNodes(state.plan, state.nodes, isMet, outside?.nodes, schedule).map((n) => ({ n, at: startable(state, n, facts, policy, schedule) }));
  const kept = judgedRows.filter(({ at }) => at.ok);
  const provisional = kept.filter(({ at }) => at.provisional.length);
  const ages = Object.values(facts.repos).map((r) => `${r.name} read ${age(r.fetchedAt, ctx.now)}`);
  const reverted = [...state.nodes.values()].filter((n) => n.status === 'done' && openReverts(state.plan, n, facts).length).map((n) => n.id);
  const notes = [
    ...provisional.map(({ n, at }) => `${n.id} would build on merged work that is not accepted yet: ${at.provisional.join(', ')}`),
    ...(reverted.length ? [`a revert is suspected, so nothing builds on: ${reverted.join(', ')}`] : []),
  ];
  const apart = outside ? unknownWaits(state, facts, policy) : [];
  return ok({ rows: kept.map(({ n }) => n), notes: [...(notes.length ? [...notes, `stored facts: ${ages.join(', ')}`] : []), ...apart, ...schedule.findings.filter(({ level }) => level === 'error').map(({ message }) => message), ...(outside?.notes ?? [])] });
}

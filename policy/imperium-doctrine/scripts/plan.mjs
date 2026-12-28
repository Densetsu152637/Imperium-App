#!/usr/bin/env node
// Plan tool: a plan or roadmap kept as data (one JSON file per node) instead of one huge Markdown file.
//
//   node tools/plan.mjs <command> --plan <dir> [--json] [--if-revision <revision>] ...
//   --version                                 the tool's release version
//   revision                                  the revision of the whole plan, and of its graph
//   --if-node <rev> | --if-node A=<rev>,...   on an edit: refuse it (exit 5) if a node changed since it was read
//   --if-graph <rev>, --if-revision <rev>     the same for dependencies and gates, and for the whole plan
//   repair [--keep-current --note <why>]      look at, or give up, a change that was interrupted
//   init --title <t>                          start a plan in <dir>
//   add <ID> --title <t> [--group g --kind k --size s --status s --repo r --path p --depends A,B --accept text
//                         --security --reason r --notes n]    (--repo, --path and --accept repeat)
//   set <ID> <field> <value>... [--pr o/r#N --issue o/r#N --accept text --check n --uncheck n --note text --force]
//   dep add|rm <ID> <DEP>...
//   merge <A> <B>... --as <A>                 union the nodes into one (pending nodes only; refuses cycles and security mixes)
//   split <ID> --part <NEW>=<n,n> [--part-title <NEW>=<title>]... --if-node <rev>
//   move-to-issue <ID> <owner/repo#N>         the node becomes an issue; dependents get a note
//   sync [--repo r] [--apply] [--overlaps] [--max-seconds n]   compare the plan with GitHub; writes only with --apply
//   sync --accept-history <owner/repo> <branch>          accept a gap in the history of a base
//   complete <ID> --prs <ref,...> | --revert-cleared <ref or sha> --note <why>   confirm the node's pull requests
//   accept <ID> [--met 1,2] [--unmet "3=<reason>"]... --title-covered yes|no [--reason <why>]   judge the merged work
//   live init --plan <dir> --name <n> --dir <new folder> --base <branch> | live list    one live copy for everybody: @<n>
//   publish [--no-push] [--allow-public] [--take main|live[=<ID,...>] --digest <digest>] | publish --discard <ID> --note <why>
//   live adopt --from <folder> --dry-run                  what another copy of the plan holds that the live one does not
//   claim take <ID> [--worktree <folder> --branch b --holder who] | claim takeover <ID> --note <why> | claim list [--all]
//   claim drop <ID> --note <why> [--force]
//   claim reconcile [--held A,B] [--free C|rest] | claim reset --note <why>
//   claim renew | claim end --pr <ref> | claim release    for the claim of the current folder
//   update [--status s --reason r] [--note t] [--pr ref] [--evidence "2=<text>" --if-node <rev>]    about the claimed node
//   history [<ID>] [--actor a] [--since <ISO time>] | history --verify    who changed what in the live plan
//   gate add <ID> [--title t --group g --node n]... | gate show|open|close <ID>
//   repo show | repo alias <repository> [<name>...] | repo rm <name>...     one name per repository, for list, ready and view
//   show <ID> | list [--status s --group g --kind k --security --repo r --holds] | ready [--repo r --holds]
//   oversplit | check [--strict]
//   render [--out <dir>]                      plan.md, plan.mmd and plan.dot (default <plan>/render)
//   view --out <file.html> [--made-at <t> --made-from <revision> --force]   one interactive page; holds the plan's whole text
//   import-md <plan.md> [--source-ref ref --alias-map <file>]   import a staged plan or ecosystem roadmap
//
// Exit 0 on success, 1 on an error or a failed check, 2 on a usage error, 4 when the claim store cannot be
// used, 5 on a conflict, 6 for an edit of a branch's own copy of a live plan, 7 without the right to a command, 8 on an
// unclear interrupted change. No error escapes as a throw. The library is in
// tools/plan/; the reference is tools/plan/README.md.
import fs from 'node:fs';
import path from 'node:path';
import { checkPlan, formatFindings } from './plan/check.mjs';
import { claimCommand, handInFor, onClaims, refuseUpdate, UPDATE_FLAGS, updateCommand } from './plan/claim-commands.mjs';
import { activeClaim, describe } from './plan/claims.mjs';
import { byHolds, chainRoot, holdCounts, oversplitChains } from './plan/graph.mjs';
import { readHistory } from './plan/history.mjs';
import { parseStagedPlan } from './plan/importmd.mjs';
import { isMain } from './plan/is-main.mjs';
import { initLive, isInLive, readRegistry } from './plan/live.mjs';
import { addNode, editDeps, editGate, logRevision, mergeNodes, moveToIssue, setFields, splitNode } from './plan/ops.mjs';
import { renderPlan } from './plan/render.mjs';
import { publishCommand } from './plan/publish.mjs';
import { addRepoAliases, canonicalRepo, describeRepos, nodeRepos, removeRepoAliases, unknownReposNote } from './plan/repos.mjs';
import { attempt, err, idCompare, ok, usageErr } from './plan/result.mjs';
import { findPlan, hostOf, recordEdit } from './plan/place.mjs';
import { notAllowed, readRole, rightOf } from './plan/rights.mjs';
import { isEcosystemRoadmap, parseEcosystemRoadmap } from './plan/roadmap-import.mjs';
import { graphRevision, needsNode, parseGuards } from './plan/revision.mjs';
import { SCHEMA_VERSION } from './plan/schema.mjs';
import { checkGuards, editing, editingNode, loadSnapshot, reading, readingLocked, readOneNode, saveAndReport } from './plan/snapshot.mjs';
import { cloneState, commitChanges, planPaths, planRevision, readPlanDir, sortKeys, stringify, withLock } from './plan/store.mjs';
import { acceptCommand, completeCommand, readyWithFacts, syncCommand } from './plan/sync.mjs';
import { forgetTransaction, hasTransaction, inspectTransaction, sweepTemps } from './plan/transaction.mjs';
import { buildModel } from './plan/view/model.mjs';
import { viewPage } from './plan/view/page.mjs';
import { checkTarget } from './plan/view/target.mjs';
import { adoptCommand, unpublished, verifyHistory } from './plan/verify.mjs';
import { VERSION } from './plan/version.mjs';

const USAGE = 'usage: plan.mjs init|add|set|dep|merge|split|move-to-issue|sync|complete|accept|update|claim|live|publish|history|gate|repo|revision|show|list|ready|oversplit|check|repair|render|view|import-md --plan <dir or @name> [--json] [--if-node <revision>] [--if-graph <revision>] [--if-revision <revision>] (see plan/README.md beside plan.mjs)';
const BOOL_FLAGS = new Set(['json', 'security', 'strict', 'help', 'holds', 'force', 'apply', 'overlaps', 'keep-current', 'branch-copy', 'all', 'no-push', 'allow-public', 'dry-run', 'verify']);
/**
 * Flags that take a value, each with what the value names. 'number' marks a flag that names a node's items by their
 * position. Positions move when a node is split, merged or edited, so `run` refuses such a flag without --if-node, whatever
 * the command. Everything that is not marked 'plain' is treated that way, so a new flag cannot be forgotten.
 */
export const VALUE_FLAGS = Object.freeze({
  'if-revision': 'plain', 'if-node': 'plain', 'if-graph': 'plain', plan: 'plain', title: 'plain', group: 'plain',
  kind: 'plain', size: 'plain', status: 'plain', repo: 'plain', path: 'plain', depends: 'plain', accept: 'plain',
  notes: 'plain', note: 'plain', reason: 'plain', pr: 'plain', issue: 'plain', as: 'plain', 'part-title': 'plain',
  out: 'plain', node: 'plain', 'source-ref': 'plain', 'alias-map': 'plain', 'made-at': 'plain', 'made-from': 'plain',
  'accept-history': 'plain', prs: 'plain', 'revert-cleared': 'plain', 'title-covered': 'plain',
  'max-seconds': 'plain', worktree: 'plain', branch: 'plain', holder: 'plain', token: 'plain', held: 'plain',
  free: 'plain', name: 'plain', dir: 'plain', base: 'plain', actor: 'plain', since: 'plain', take: 'plain', digest: 'plain', discard: 'plain', from: 'plain',
  check: 'number', uncheck: 'number', met: 'number', unmet: 'number', part: 'number', evidence: 'number',
});

/** Flags that only some commands know; anywhere else they are a usage error, so a slip is not silently ignored. */
const FLAG_COMMANDS = {
  holds: ['list', 'ready'], force: ['view', 'set', 'claim'], 'made-at': ['view'], 'made-from': ['view'], apply: ['sync'], overlaps: ['sync'], 'max-seconds': ['sync'], 'keep-current': ['repair'],
  worktree: ['claim'], branch: ['claim'], holder: ['claim'], token: ['claim'], held: ['claim'], free: ['claim'], all: ['claim'],
  name: ['live'], dir: ['live'], base: ['live'], actor: ['history'], since: ['history'], evidence: ['update'],
  take: ['publish'], discard: ['publish'], 'no-push': ['publish'], 'allow-public': ['publish'], digest: ['publish'], from: ['live'], 'dry-run': ['live'], verify: ['history'], 'accept-history': ['sync'],
  prs: ['complete'], 'revert-cleared': ['complete'], met: ['accept'], unmet: ['accept'], 'title-covered': ['accept'],
};

/** Commands that change the plan, with the position of their one node ID (0: none). Only these take --if-node and --if-graph. */
const EDITS = { add: 0, set: 1, dep: 2, merge: 0, split: 1, 'move-to-issue': 1, gate: 0, repo: 0, 'import-md': 0, sync: 0, complete: 1, accept: 1, update: 1 };

/** Split argv into positionals and flags; a value flag collects every value given (always a list). */
export function parseArgv(argv) {
  const pos = [];
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith('--')) { pos.push(a); continue; }
    const name = a.slice(2);
    if (BOOL_FLAGS.has(name)) flags[name] = true;
    else if (Object.hasOwn(VALUE_FLAGS, name)) {
      if (i + 1 >= argv.length || /^--if-(?:revision|node|graph)(?:=|$)/.test(argv[i + 1])) return usageErr(`--${name} needs a value`);
      (flags[name] ??= []).push(argv[++i]);
    } else return usageErr(`unknown flag ${a}`);
  }
  return ok({ pos, flags });
}

const one = (f, k) => f[k]?.[f[k].length - 1];
/** A setting from the environment: IMPERIUM_PLAN_<name>, or the older DOCTRINE_PLAN_<name>. */
const setting = (env, name) => env[`IMPERIUM_PLAN_${name}`] || env[`DOCTRINE_PLAN_${name}`];
const csv = (f, k) => (f[k] ?? []).flatMap((v) => v.split(',')).map((x) => x.trim()).filter(Boolean);
const pad = (rows) => {
  const w = rows[0].map((_, c) => Math.max(...rows.map((r) => String(r[c]).length)));
  return rows.map((r) => r.map((x, c) => String(x).padEnd(w[c])).join('  ').trimEnd()).join('\n');
};
const nodeLine = (n) => [n.id, n.status, n.group, n.kind, n.size ?? '-', n.security ? 'security' : '', n.title];

/** Notes for stderr about the repository names a listing used: names the alias map does not know, and a --repo nothing uses. */
function repoNotes({ plan, nodes }, f) {
  const used = new Set([...nodes.values()].flatMap((n) => nodeRepos(plan, n)));
  const absent = (f.repo ?? []).filter((r) => !used.has(canonicalRepo(plan, r)));
  return [unknownReposNote(plan, nodes.values()), ...absent.map((r) => `no node uses repository ${r}`)].filter(Boolean);
}

/**
 * The --repo filter and the --holds order over rows already in ID order. With --holds each text line starts with the
 * number of open nodes that the row holds up.
 */
function selectRows(state, rows, f) {
  const wanted = f.repo && new Set(f.repo.map((r) => canonicalRepo(state.plan, r)));
  const kept = wanted ? rows.filter((n) => nodeRepos(state.plan, n).some((r) => wanted.has(r))) : rows;
  if (!f.holds) return { rows: kept, holds: null, lines: kept.map(nodeLine) };
  const holds = holdCounts(state.plan, state.nodes);
  const sorted = [...kept].sort(byHolds(holds));
  return { rows: sorted, holds, lines: sorted.map((n) => [`holds ${holds.get(n.id)}`, ...nodeLine(n)]) };
}

const showNode = (n, revision) => {
  const text = [`${n.id}: ${n.title}`, `status ${n.status}${n.blockedReason ? ` (${n.blockedReason})` : ''}, group ${n.group}, kind ${n.kind}, size ${n.size ?? 'unset'}${n.security ? `, security: ${n.securityReason}` : ''}`,
    `depends on: ${n.depends.join(', ') || 'none'}`, n.aliases.length ? `aliases: ${n.aliases.join(', ')}` : '', n.repos.length ? `repos: ${n.repos.join(', ')}` : '', n.paths.length ? `paths: ${n.paths.join(', ')}` : '',
    n.prs.length ? `prs: ${n.prs.join(', ')}` : '', n.issues.length ? `issues: ${n.issues.join(', ')}` : '',
    ...n.acceptance.map((a, i) => `  ${i + 1}. [${a.done ? 'x' : ' '}] ${a.text}${a.origin !== n.id ? ` (from ${a.origin})` : ''}${!a.done && a.unmet ? ` (unmet: ${a.unmet})` : ''}${!a.done && a.reported ? ` (reported by ${a.reported.by}: ${a.reported.text})` : ''}`), n.notes ? `notes: ${n.notes}` : '',
    `revision: ${revision}`].filter(Boolean).join('\n');
  return ok({ text, data: { ...n, nodeRevision: revision } });
};

/** `show` for an ID that has no file of its own: an alias or a moved node of an imported roadmap, or none. */
function showFrom({ nodes, plan, revisions }, id) {
  const n = nodes.get(id) ?? (plan.source && [...nodes.values()].find((node) => node.aliases.includes(id)));
  if (n) return showNode(n, revisions.get(n.id));
  const move = plan.source && plan.moves.find((item) => item.id === id || item.aliases?.includes(id));
  return move ? ok({ text: `${move.id} moved to ${move.ref}`, data: move }) : err(`no node ${id}`);
}

/** Look at an interrupted change, or keep the files as they are and forget it. Runs beside the change, under the lock. */
function repairCommand(ctx, _pos, f) {
  const note = one(f, 'note')?.trim();
  if (f['keep-current'] && !note) return usageErr('repair --keep-current needs --note <why>');
  if (f.note && !f['keep-current']) return usageErr('--note goes with --keep-current');
  return withLock(ctx.dir, () => {
    if (!hasTransaction(ctx.dir)) return ok({ text: 'nothing to repair', data: { files: [], verdict: 'none' } });
    const seen = inspectTransaction(ctx.dir);
    if (!f['keep-current']) {
      if (!seen.ok) return ok({ text: `an interrupted change was recorded, but ${seen.error}. To keep the files as they are: repair --keep-current --note <why>`, data: { files: [], verdict: 'unreadable', reason: seen.error } });
      const { files, verdict } = seen.value;
      const says = { before: 'as before the change', after: 'as after the change', other: 'neither as before nor as after' };
      const lines = files.map((x) => `${x.path}: ${says[x.state]}${x.isReady ? '' : ', and its new content is missing'}`);
      const advice = verdict === 'unclear' ? 'This needs your decision. To keep the files as they are: repair --keep-current --note <why>' : 'The next command repairs this by itself.';
      return ok({ text: [...lines, advice].join('\n'), data: { files: files.map(({ path: file, state, isReady }) => ({ path: file, state, isReady })), verdict } });
    }
    const read = readPlanDir(ctx.dir);
    if (!read.ok) return read;
    const wrong = checkPlan(read.value).find((x) => x.level === 'error');
    if (wrong) return err(`the plan does not pass check as it is, so nothing was changed: ${wrong.message}`);
    const before = { plan: read.value.plan, nodes: new Map() };
    const after = cloneState(before);
    logRevision(after, ctx.now, 'repair', `kept the files as they were after an interrupted change: ${note}`);
    const saved = saveAndReport(ctx, before, after, ok({ text: '' }));
    if (!saved.ok) return saved;
    const gone = forgetTransaction(ctx.dir);
    if (!gone.ok) return gone;
    sweepTemps(ctx.dir);
    return ok({ text: 'kept the files as they are; the interrupted change is forgotten', data: { kept: true } });
  }, { ...ctx, keepTransaction: true });
}

const COMMANDS = {
  revision: (ctx) => reading(ctx, (state) => {
    const revision = planRevision(state);
    const graph = graphRevision(state);
    return ok({ text: revision, data: { revision, graph }, notes: [`graph ${graph}`] });
  }),
  init(ctx, pos, f) {
    const title = one(f, 'title');
    if (!title?.trim()) return usageErr('init needs --title');
    const made = attempt(() => fs.mkdirSync(planPaths(ctx.dir).nodes, { recursive: true }));
    if (!made.ok) return made;
    return withLock(ctx.dir, () => {
      if (fs.existsSync(planPaths(ctx.dir).plan)) return err(`a plan already exists in ${ctx.dir}`);
      const state = { plan: { schema: SCHEMA_VERSION, title: title.trim(), groups: [], gates: [], revisions: [], moves: [] }, nodes: new Map() };
      logRevision(state, ctx.now, 'init', 'plan created');
      const saved = commitChanges([{ file: planPaths(ctx.dir).plan, content: stringify(state.plan) }], ctx.io);
      return saved.ok ? ok({ text: `started plan "${title.trim()}" in ${ctx.dir}`, data: { dir: ctx.dir, title: title.trim() } }) : saved;
    }, ctx);
  },
  add: (ctx, [, id], f) => editing(ctx, (s) => addNode(s, {
    id, title: one(f, 'title'), group: one(f, 'group'), kind: one(f, 'kind'), size: one(f, 'size'), status: one(f, 'status'),
    security: f.security === true, reason: one(f, 'reason'), repos: csv(f, 'repo'), paths: f.path ?? [], depends: csv(f, 'depends'), accept: f.accept ?? [], notes: one(f, 'notes') ?? '',
  })),
  set(ctx, [, id, ...rest], f) {
    if (rest.length % 2) return usageErr('set takes <ID> then pairs of <field> <value>');
    const pairs = [];
    for (let i = 0; i < rest.length; i += 2) pairs.push([rest[i], rest[i + 1]]);
    const extra = { pr: f.pr, issue: f.issue, accept: f.accept, check: f.check, uncheck: f.uncheck, note: f.note, force: f.force };
    if (!pairs.length && !Object.values(extra).some(Boolean)) return usageErr('set needs a field and value, or --pr, --issue, --accept, --check, --uncheck or --note');
    if (pairs.length && (ctx.live || pairs.some(([k]) => k === 'notes'))) {
      const allowed = needsNode(ctx.guards, id, ctx.live ? 'replacing a value in a live plan' : 'replacing the notes');
      if (!allowed.ok) return allowed;
    }
    const done = editingNode(ctx, id, (s) => setFields(s, id, pairs, extra));
    if (!done.ok || !f.pr || !ctx.live) return done;
    const ended = handInFor(ctx, id);
    const note = !ended.ok ? ended.error : ended.value ? `this ended the claim of ${ended.value.holder}` : null;
    return ok({ ...done.value, notes: note ? [note] : [] });
  },
  dep(ctx, [, action, id, ...deps]) {
    if (!['add', 'rm'].includes(action)) return usageErr('usage: dep add|rm <ID> <DEP>...');
    return editing(ctx, (s) => editDeps(s, action, id, deps));
  },
  merge: (ctx, [, ...ids], f) => editing(ctx, (s) => mergeNodes(s, ids, one(f, 'as'), ctx.now)),
  split(ctx, [, id], f) {
    const titles = new Map((f['part-title'] ?? []).map((t) => [t.split('=')[0], t.slice(t.indexOf('=') + 1)]));
    const parts = [];
    for (const p of f.part ?? []) {
      const m = /^([^=]+)=([\d,\s]+)$/.exec(p);
      if (!m) return usageErr(`--part must look like NEWID=1,2 (got ${p})`);
      parts.push({ id: m[1], title: titles.get(m[1]), items: m[2].split(',').filter((x) => x.trim()).map(Number) });
    }
    return editing(ctx, (s) => splitNode(s, id, parts, ctx.now));
  },
  'move-to-issue': (ctx, [, id, ref]) => editing(ctx, (s) => moveToIssue(s, id, ref, ctx.now)),
  sync: syncCommand,
  update: updateCommand,
  claim: claimCommand,
  live(ctx, [, action], f) {
    if (action === 'list') {
      const plans = readRegistry(ctx.env);
      if (!plans.ok) return plans;
      const rows = Object.values(plans.value).map(({ name, plan, base }) => ({ name: `@${name}`, plan, base }));
      return ok({ text: rows.length ? pad(rows.map(Object.values)) : 'no live plans', data: rows });
    }
    if (action === 'adopt') return adoptCommand(ctx, f);
    if (action !== 'init') return usageErr('usage: live init --plan <dir> --name <name> --dir <new folder> --base <branch> | live list | live adopt --from <folder> --dry-run');
    const made = initLive(ctx, ctx.dir, { name: one(f, 'name'), dir: one(f, 'dir'), base: one(f, 'base') });
    if (!made.ok) return made;
    return ok({ text: `the live plan is @${made.value.name}, in ${made.value.plan}, from ${made.value.base} at ${made.value.commit.slice(0, 12)}. Never commit, check out or reset in that folder`, data: made.value, notes: ['Git now has the setting extensions.worktreeConfig in this repository, because the live copy holds only a part of the files; the README says how to undo it'] });
  },
  publish: publishCommand,
  history(ctx, [, id], f) {
    if (!ctx.live) return err('only a live plan has a history');
    if (f.verify) return verifyHistory(ctx);
    if (f.since && Number.isNaN(Date.parse(one(f, 'since')))) return usageErr('--since needs an ISO time');
    const read = readHistory(ctx.dir, { id, actor: one(f, 'actor'), since: f.since && new Date(one(f, 'since')).toISOString() });
    const { lines, unreadable } = read.value;
    const text = lines.map((l) => `${l.at}  ${l.actor}  ${l.command}  ${l.nodes.map((n) => `${n.id}: ${n.fields.join(', ')}`).join('; ')}${l.plan ? `  plan: ${l.plan.join(', ')}` : ''}`);
    const open = unpublished(ctx);
    return ok({ text: text.join('\n') || 'no edits yet', data: lines, notes: [...(unreadable ? [`${unreadable} line(s) of the history cannot be read`] : []), ...(open.ok ? [`${open.value} plan file(s) are not in a published batch yet`] : [])] });
  },
  complete: completeCommand,
  accept: acceptCommand,
  gate(ctx, [, action, id], f) {
    if (action === 'show') return reading(ctx, ({ plan }) => {
      const gate = plan.gates.find((item) => item.id === id);
      if (!gate) return err(`no gate ${id}`);
      const lines = [`${gate.id}: ${gate.title} (${gate.open ? 'open' : 'closed'})`,
        `held groups: ${gate.groups.join(', ') || 'none'}`, `held nodes: ${gate.nodes.join(', ') || 'none'}`,
        `prerequisites: ${[...(gate.dependsOnNodes ?? []), ...(gate.dependsOnGates ?? []).map((key) => `gate ${key}`)].join(', ') || 'none'}`,
        ...(gate.acceptance ?? []).map((item) => `- [${item.done ? 'x' : ' '}] ${item.text}`)];
      return ok({ text: lines.join('\n'), data: gate });
    });
    if (!['add', 'open', 'close'].includes(action)) return usageErr('usage: gate add|show|open|close <ID>');
    return editing(ctx, (s) => editGate(s, action, id, { title: one(f, 'title'), groups: f.group, nodes: f.node }, ctx.now));
  },
  show(ctx, [, id]) {
    const own = readOneNode(ctx, id);
    const shown = own ? showNode(own.node, own.revision) : reading(ctx, (state) => showFrom(state, id));
    if (!shown.ok || !ctx.live) return shown;
    const held = onClaims(ctx, (db) => ok(activeClaim(db, id) ?? null));
    if (!held.ok) return ok({ ...shown.value, notes: [held.error] });
    const claim = held.value && describe(held.value, ctx.now);
    if (!claim) return shown;
    const { worktree: _where, ...rest } = claim;
    return ok({ text: `${shown.value.text}\nclaimed by ${claim.holder}, branch ${claim.branch} (${claim.state})${claim.announcedPr ? `, announced ${claim.announcedPr}` : ''}`, data: { ...shown.value.data, claim: rest } });
  },
  list: (ctx, _pos, f) => reading(ctx, (state) => {
    const want = (k, v) => !f[k] || f[k].includes(v);
    const matching = [...state.nodes.values()].filter((n) => want('status', n.status) && want('group', n.group) && want('kind', n.kind) && (!f.security || n.security)).sort((a, b) => idCompare(a.id, b.id));
    const { rows, holds, lines } = selectRows(state, matching, f);
    return ok({ text: rows.length ? pad(lines) : 'no matching nodes', data: rows.map((n) => ({ ...n, nodeRevision: state.revisions.get(n.id), ...(holds ? { holds: holds.get(n.id) } : {}) })), notes: repoNotes(state, f) });
  }),
  ready: (ctx, _pos, f) => reading(ctx, (state) => {
    const ready = readyWithFacts(ctx, state);
    if (!ready.ok) return ready;
    const { rows, lines } = selectRows(state, ready.value.rows, f);
    return ok({ text: rows.length ? pad(lines) : 'nothing is ready', data: rows.map((n) => n.id), notes: [...repoNotes(state, f), ...ready.value.notes] });
  }),
  repo(ctx, [, action, ...names]) {
    if (action === 'show') return reading(ctx, (state) => {
      const data = describeRepos(state);
      const line = (r) => [r.name, `${r.nodes} node(s)`, r.known ? r.aliases.join(', ') : 'not in the alias map'];
      return ok({ text: data.repositories.length ? pad(data.repositories.map(line)) : 'no repositories', data });
    });
    if (!['alias', 'rm'].includes(action) || !names.length) return usageErr('usage: repo show | repo alias <repository> [<name>...] | repo rm <name>...');
    return editing(ctx, (s) => (action === 'alias' ? addRepoAliases(s, names[0], names.slice(1)) : removeRepoAliases(s, names)));
  },
  oversplit: (ctx) => reading(ctx, (state) => {
    const canMerge = (ids) => mergeNodes(cloneState(state), ids, chainRoot(state.nodes, ids), ctx.now).ok;
    const chains = oversplitChains(state.nodes, canMerge);
    const proposals = chains.map((ids) => {
      const as = chainRoot(state.nodes, ids);
      return { group: state.nodes.get(ids[0]).group, nodes: ids, as, command: `merge ${ids.join(' ')} --as ${as}` };
    });
    const text = proposals.length ? proposals.map((p) => `${p.group}: ${p.nodes.join(', ')}  ->  plan.mjs ${p.command}`).join('\n') : 'no oversplit chains';
    return ok({ text, data: { proposals } });
  }),
  check: (ctx, _pos, f) => reading(ctx, (state) => {
    const findings = checkPlan(state);
    const errors = findings.filter((x) => x.level === 'error').length;
    const failed = errors > 0 || (f.strict === true && findings.length > 0);
    return ok({ text: formatFindings(findings, state.nodes.length), data: { ok: !failed, errors, warnings: findings.length - errors, findings }, code: failed ? 1 : 0 });
  }, ({ dir }, options) => readPlanDir(dir, options)),
  repair: repairCommand,
  render: (ctx, _pos, f) => readingLocked(ctx, ({ plan, nodes }) => {
    if (ctx.live && !f.out) return usageErr('render needs --out <folder> here, because the live plan holds only the plan itself');
    const out = path.resolve(one(f, 'out') ?? path.join(ctx.dir, 'render'));
    const files = renderPlan(plan, [...nodes.values()]);
    const saved = commitChanges(Object.entries(files).map(([name, content]) => ({ file: path.join(out, name), content })), ctx.io);
    return saved.ok ? ok({ text: `rendered ${Object.keys(files).join(', ')} to ${out}`, data: { out, files: Object.keys(files) } }) : saved;
  }),
  view(ctx, _pos, f) {
    if (!one(f, 'out')) return usageErr('view needs --out <file.html>');
    const target = checkTarget(path.resolve(one(f, 'out')), { force: f.force === true });
    if (!target.ok) return target;
    return readingLocked(ctx, (state) => {
      const model = buildModel(state, { madeAt: one(f, 'made-at'), madeFrom: one(f, 'made-from') });
      const page = viewPage(model);
      if (!page.ok) return page;
      const saved = commitChanges([{ file: target.value, content: page.value }], ctx.io);
      if (!saved.ok) return saved;
      const text = `wrote ${model.items.length} item(s) to ${target.value}; the page contains the plan's whole text, so share it only with people who may read the plan`;
      return ok({ text, data: { out: target.value, items: model.items.length, notices: model.notices }, notes: model.notices });
    });
  },
  'import-md'(ctx, [, file], flags) {
    if (!file) return usageErr('import-md needs the path of a plan Markdown file');
    const text = attempt(() => fs.readFileSync(file, 'utf8'));
    if (!text.ok) return err(`cannot read ${file}: ${text.error}`);
    const roadmap = isEcosystemRoadmap(text.value);
    const aliasFile = one(flags, 'alias-map');
    if (!roadmap && (aliasFile || one(flags, 'source-ref'))) return usageErr('--source-ref and --alias-map apply to ecosystem roadmap import');
    const aliasMap = aliasFile ? attempt(() => fs.readFileSync(aliasFile, 'utf8')) : ok(undefined);
    if (!aliasMap.ok) return err(`cannot read ${aliasFile}: ${aliasMap.error}`);
    const parsed = roadmap
      ? parseEcosystemRoadmap(text.value, { sourceRef: one(flags, 'source-ref') ?? path.basename(file), aliasMap: aliasMap.value })
      : parseStagedPlan(text.value);
    if (!parsed.ok) return parsed;
    if (ctx.expected === undefined) {
      const made = attempt(() => fs.mkdirSync(planPaths(ctx.dir).nodes, { recursive: true }));
      if (!made.ok) return made;
    }
    return withLock(ctx.dir, () => {
      const exists = fs.existsSync(planPaths(ctx.dir).plan);
      if (!exists && ctx.expected !== undefined) return err('stale revision: no existing plan to import into');
      const before = exists ? loadSnapshot(ctx) : ok({ plan: { schema: SCHEMA_VERSION, title: parsed.value.title, groups: [], gates: [], revisions: [], moves: [] }, nodes: new Map() });
      if (!before.ok) return before;
      const guarded = checkGuards(ctx, () => before.value);
      if (!guarded.ok) return guarded;
      sweepTemps(ctx.dir);
      const after = cloneState(before.value);
      if (after.plan.source && parsed.value.source) return err('the plan already has a roadmap source; nothing was imported');
      if (parsed.value.source) after.plan.source = parsed.value.source;
      for (const n of parsed.value.nodes) {
        if (after.nodes.has(n.id)) return err(`node ${n.id} already exists in the plan; nothing was imported`);
        after.nodes.set(n.id, n);
      }
      for (const g of parsed.value.groups) if (!after.plan.groups.some((x) => x.id === g.id)) after.plan.groups.push(g);
      for (const key of ['gates', 'moves']) {
        for (const item of parsed.value[key] ?? []) {
          if (after.plan[key].some((existing) => existing.id === item.id)) return err(`${item.id} already exists in ${key}; nothing was imported`);
          after.plan[key].push(item);
        }
      }
      const check = checkPlan({ plan: after.plan, nodes: [...after.nodes.values()], problems: [] }).filter((x) => x.level === 'error');
      if (check.length) return err(`the imported plan is not valid: ${check[0].message}; nothing was imported`);
      logRevision(after, ctx.now, 'import-md', `imported ${parsed.value.nodes.length} node(s) from ${path.basename(file)}`);
      const saved = saveAndReport(ctx, before.value, after, ok({ text: '' }));
      const n = parsed.value.nodes.length;
      const summary = parsed.value.source ? {
        edges: parsed.value.nodes.reduce((total, node) => total + node.depends.length, 0),
        groups: parsed.value.groups.length, gates: parsed.value.gates.length, moves: parsed.value.moves.length,
        source: parsed.value.source,
      } : {};
      return saved.ok ? ok({ text: `imported ${n} node(s) into ${ctx.dir}`, data: { imported: n, ids: parsed.value.nodes.map((x) => x.id).sort(idCompare), ...summary } }) : saved;
    }, ctx);
  },
};

/**
 * Run one command. Returns a Result of the output text (`code` is a non-zero exit code for a failed check; `notes` are
 * remarks that main prints on stderr, so --json output keeps its shape).
 * opts: { env, now (a Date), io (fs functions for tests), lockWaitMs, github (runs gh with an argument list),
 * progress (gets lines about a running sync), clock (ms), cwd, onStep (tests: gets the name of each step of publish),
 * originOf (tests: stands in for the addresses of origin) }. The environment variables IMPERIUM_PLAN_DIR,
 * IMPERIUM_PLAN_NOW (an ISO time) and IMPERIUM_PLAN_LOCK_WAIT_MS set the plan directory, the clock and the lock wait.
 * The older DOCTRINE_PLAN_* names still work; the IMPERIUM_PLAN_* one wins when both are set.
 */
export function run(argv, opts = {}) {
  const env = opts.env ?? process.env;
  if (argv.length === 1 && argv[0] === '--version') return { ok: true, value: VERSION, notes: [] };
  const parsed = parseArgv(argv);
  if (!parsed.ok) return parsed;
  const { pos, flags } = parsed.value;
  const cmd = pos[0];
  const known = cmd !== undefined && Object.hasOwn(COMMANDS, cmd);
  if (!known || flags.help) return usageErr(cmd && !known ? `unknown command ${cmd}\n${USAGE}` : USAGE);
  if (cmd === 'update' && (pos.length > 2 || Object.keys(flags).some((name) => !UPDATE_FLAGS.includes(name)))) return refuseUpdate();
  const stray = Object.keys(FLAG_COMMANDS).find((name) => flags[name] && !FLAG_COMMANDS[name].includes(cmd));
  if (stray) return usageErr(`--${stray} is not supported by ${cmd}`);
  const role = readRole(cmd, flags.as);
  if (!role.ok) return role;
  if (flags.as) flags.as = role.value.as;
  const cwd = opts.cwd ?? process.cwd();
  const right = rightOf(cmd, pos[1], flags);
  const found = findPlan({ env, cwd, flags, right, isRoot: role.value.isRoot, given: one(flags, 'plan') ?? setting(env, 'DIR') });
  if (!found.ok) return found;
  const place = found.value;
  const now = opts.now ?? new Date(setting(env, 'NOW') || Date.now());
  const expected = one(flags, 'if-revision');
  if (flags['if-revision'] && (flags['if-revision'].length !== 1 || !/^[0-9a-f]{64}$/.test(expected))) {
    return usageErr('--if-revision needs exactly one revision from the revision command');
  }
  if (expected !== undefined && ['init', 'revision', 'check', 'repair'].includes(cmd)) {
    return usageErr(`--if-revision is not supported by ${cmd}`);
  }
  const guarding = flags['if-node'] ? 'if-node' : flags['if-graph'] ? 'if-graph' : null;
  if (guarding && !(cmd in EDITS)) return usageErr(`--${guarding} is not supported by ${cmd}`);
  const target = cmd === 'update' ? place.claimed.claim.node : EDITS[cmd] ? pos[EDITS[cmd]] : undefined;
  const guards = parseGuards({ node: flags['if-node'], graph: flags['if-graph'] }, target);
  if (!guards.ok) return guards;
  const repairs = [];
  const who = { actor: role.value.isRoot ? 'root' : 'somebody', ...hostOf(env) };
  const ctx = {
    expected, guards: guards.value, onRepair: (note) => repairs.push(note), env, cwd, who, live: place.live, claimed: place.claimed, github: opts.github, progress: opts.progress,
    clock: opts.clock, onStep: opts.onStep, originOf: opts.originOf, dir: place.dir, now, io: opts.io, lockWaitMs: opts.lockWaitMs ?? (setting(env, 'LOCK_WAIT_MS') ? Number(setting(env, 'LOCK_WAIT_MS')) : undefined),
  };
  if (place.live) ctx.onSaved = (change) => recordEdit(ctx, right.name, change);
  if (place.noWrites) repairs.push(place.noWrites.error);
  const written = ['render', 'view'].includes(cmd) && one(flags, 'out');
  if (written && !role.value.isRoot && isInLive(env, path.resolve(cwd, written))) return notAllowed('the live plan folder holds only the plan; name another place with --out');
  if (place.copyOf) repairs.push(`this is a branch's own copy; the live plan is @${place.copyOf.name} at ${place.copyOf.plan}`);
  if (['add', 'set', 'show', 'move-to-issue', 'split', 'dep', 'complete', 'accept'].includes(cmd) && !pos[1]) return usageErr(`${cmd} needs a node ID`);
  const numbered = Object.keys(flags).find((name) => Object.hasOwn(VALUE_FLAGS, name) && VALUE_FLAGS[name] !== 'plain');
  if (numbered && target === undefined) return usageErr(`--${numbered} is not supported by ${cmd}`);
  if (numbered) {
    const allowed = needsNode(ctx.guards, target, `--${numbered} names items by their number, so ${cmd}`);
    if (!allowed.ok) return allowed;
  }
  if (['complete', 'accept'].includes(cmd) && pos.length > 2) return usageErr(`${cmd} takes one node ID`);
  const r = COMMANDS[cmd](ctx, pos, flags);
  if (!r.ok) return { ...r, notes: repairs };
  const { text, data, code, notes } = r.value;
  return { ok: true, value: flags.json ? JSON.stringify(sortKeys(data ?? { ok: true })) : text, code: code ?? 0, notes: [...repairs, ...(notes ?? [])] };
}

/** Write at once: sync blocks the event loop, so process.stderr would show its lines only at the end. */
const writeProgress = (text) => { attempt(() => fs.writeSync(2, `plan: ${text}\n`)); };

/** CLI entry: prints the output or the message and returns the exit code. */
export function main(argv, opts = {}) {
  let result;
  try {
    result = run(argv, { progress: writeProgress, ...opts });
  } catch (e) {
    result = err(e instanceof Error ? e.message : String(e));
  }
  if (result.ok) {
    process.stdout.write(`${result.value}\n`);
    for (const note of result.notes) process.stderr.write(`plan: note: ${note}\n`);
    return result.code ?? 0;
  }
  for (const note of result.notes ?? []) process.stderr.write(`plan: note: ${note}\n`);
  process.stderr.write(argv.includes('--json') ? `${JSON.stringify({ ok: false, error: result.error, ...result.data })}\n` : `plan: ${result.error}\n`);
  return result.usage ? 2 : result.exit ?? 1;
}

if (isMain(import.meta.url)) process.exitCode = main(process.argv.slice(2));

// The commands around claims: claim take, renew, end, release, takeover, drop, list, reconcile, reset, and `update`, with which an
// agent reports about its own node. Locks are always taken in one order: the plan, then the claim store.
import fs from 'node:fs';
import path from 'node:path';
import { activeClaim, activeClaims, claimByToken, describe, endClaim, extraOf, forestClaim, membersOfClaim, MAX_UPDATES, openClaims, SUSPECT_MS, takeClaim, touchClaim } from './claims.mjs';
import { git, realPath, worktreeOf } from './git.mjs';
import { buildOrder, dependencyEdges, membersOf } from './forest.mjs';
import { gatesHolding } from './graph.mjs';
import { scheduleWithLinks } from './external.mjs';
import { normStatus } from './ops.mjs';
import { attempt, err, idCompare, ok, usageErr } from './result.mjs';
import { notAllowed } from './rights.mjs';
import { checkCriterionRevision } from './revision.mjs';
import { isPendingCheckoff, otherObservation, REF_RE } from './schema.mjs';
import { editNodeLocked, editPlanLocked, loadScheduleSnapshot, readingLocked } from './snapshot.mjs';
import { planKey, putAside, STORE_EXIT, storeFile, withStore } from './state.mjs';
import { readNodeFile, slug, withLock } from './store.mjs';
import { clean } from './text.mjs';
import { startable } from './usable.mjs';
import { writeClaimFile } from './live.mjs';
import { known } from './sync.mjs';

const QUIET_MS = 15 * 60000;
const MAX_NOTE = 2000;
const MAX_EVIDENCE = 500;
const last = (f, k) => f[k]?.at(-1);
const csv = (list = []) => list.flatMap((v) => v.split(',')).map((x) => x.trim()).filter(Boolean);
const whoIs = (ctx, f) => ({ holder: clean(last(f, 'holder') ?? 'agent', 60) || 'agent', host: ctx.who.host, session: ctx.who.session });

/** The key of the plan's claim store. */
export const storeKey = (ctx) => (ctx.live ? ok(ctx.live.key) : ctx.claimed ? ok(ctx.claimed.claim.key) : planKey(ctx.dir));

/** Run fn(db) on the claims of this plan. Without a store fn is not called, and the value is null. */
export function onClaims(ctx, fn, options) {
  const key = storeKey(ctx);
  return key.ok ? withStore(ctx.env, key.value, fn, options) : key;
}

/** Run fn(db, claim) with the claim of the current folder, or of --token. */
function withOwnClaim(ctx, f, fn) {
  const token = last(f, 'token') ?? ctx.claimed?.claim.token;
  const r = onClaims(ctx, (db) => {
    const claim = claimByToken(db, token, f.token ? null : ctx.claimed.top);
    if (!claim.ok) return claim;
    ctx.who.actor = claim.value.holder;
    return fn(db, claim.value);
  });
  if (!r.ok || r.value !== null) return r;
  return { ...err('the claim store of this plan is gone, so no claim can be checked. Change nothing, and report that to the coordinating session'), exit: STORE_EXIT, data: { code: 'store-unusable' } };
}

/** The last sign of life in a worktree: its newest commit or changed file, as ms, or 0. */
function lastChange(worktree, branch) {
  if (!fs.existsSync(worktree)) return 0;
  const times = [git(worktree, 'log', '-1', '--format=%ct', 'HEAD'), git(worktree, 'log', '-1', '--format=%ct', `refs/heads/${branch}`)].filter((r) => r.ok).map((r) => Number(r.value) * 1000);
  const changed = git(worktree, 'status', '--porcelain', '-z', '--no-renames', '--untracked-files=all');
  const files = changed.ok ? changed.value.split('\0').filter(Boolean).slice(0, 2000).map((l) => l.slice(3)) : [];
  return Math.max(0, ...times, ...files.map((f) => attempt(() => fs.statSync(path.join(worktree, f)).mtimeMs).value ?? 0));
}

/** Describe a claim; a commit made since the last renewal keeps it from looking suspect. */
function withLife(claim, now) {
  const seen = describe(claim, now);
  if (seen.state !== 'suspect') return seen;
  const commit = git(claim.worktree, 'log', '-1', '--format=%cI', `refs/heads/${claim.branch}`);
  const time = commit.ok ? Date.parse(commit.value) : NaN;
  return time > Date.parse(claim.renewed_at) && time <= now.getTime() ? describe(claim, now, new Date(time).toISOString()) : seen;
}
const claimLine = (c) => `${c.node}  ${c.state}  ${c.holder} (${c.host})  ${c.branch}  ${c.worktree}${c.announcedPr ? `  announced ${c.announcedPr}` : ''}`;

/** Why a node cannot be worked on now, or null. The same rules as for `ready`, but an open or merged pull request is no obstacle. */
export function obstacle(ctx, state, node, { facts, policy }, together) {
  if (['done', 'blocked', 'owner-deferred'].includes(node.status)) return `its status is ${node.status}`;
  if (node.kind === 'unrefined') return 'it is unrefined';
  const schedule = scheduleWithLinks(ctx, state, facts.external);
  const problem = schedule.blocked.get(node.id);
  if (problem) return `${problem.message} [${problem.code}]`;
  const [gate] = gatesHolding(state.plan, node);
  if (gate) return `gate ${gate.id} holds it`;
  const at = startable(state, node, facts, policy, schedule, together);
  return at.ok ? null : `${at.dep ? `it waits for ${at.dep}: ` : ''}${at.detail} [${at.code}]`;
}

/** The forest and its open members in build order, or an error. */
export function openMembers(state, id) {
  const forest = state.plan.forests?.find((x) => x.id === id);
  if (!forest) return err(`no forest ${id}`);
  const list = buildOrder(membersOf(state.plan, state.nodes).get(id), dependencyEdges(state.plan, state.nodes)).filter((n) => n.status !== 'done');
  return list.length ? ok({ forest, list }) : err(`forest ${id} has no open member`);
}

/**
 * Claim for a folder: checks the node and the folder, then stores the claim and puts its file into the folder's Git data.
 * With `forestId`, every open member of that forest is checked and one claim covers them all.
 */
function claimFor(ctx, nodeId, f, before, forestId) {
  const folder = path.resolve(ctx.cwd, last(f, 'worktree') ?? '.');
  const place = fs.existsSync(folder) ? worktreeOf(folder) : ok(null);
  if (!place.ok) return place;
  const at = place.value;
  if (!at) return err(`${folder} is not in a Git worktree; create the node's worktree first`);
  if (ctx.live?.mode === 'primary' && at.gitDir === at.commonDir) {
    return err('a primary live plan requires a linked worktree for each claim; name it with --worktree');
  }
  if (ctx.live && realPath(ctx.live.worktree) === at.top) return err('the live plan folder is not a place to work in; name the worktree of the node');
  const branch = last(f, 'branch');
  if (branch !== undefined && !git(at.top, 'check-ref-format', '--branch', branch).ok) return usageErr('--branch needs a branch name');
  return readingLocked(ctx, (state) => {
    const group = forestId === undefined ? null : openMembers(state, forestId);
    if (group && !group.ok) return group;
    const targets = group ? group.value.list : [state.nodes.get(nodeId)];
    if (!targets[0]) return err(`no node ${nodeId}`);
    const context = known(ctx, state);
    if (!context.ok) return context;
    const together = new Set(group ? targets.map((n) => n.id) : []);
    for (const node of targets) {
      const why = obstacle(ctx, state, node, context.value, together);
      if (why) return { ...err(group ? `forest ${forestId} cannot be claimed, nothing was taken: ${node.id}: ${why}` : `${node.id} cannot be claimed: ${why}`), data: { code: 'not-startable' } };
    }
    const id = (targets.find((n) => n.status !== 'in review') ?? targets[0]).id;
    const key = storeKey(ctx);
    if (!key.ok) return key;
    return withStore(ctx.env, key.value, (db) => {
      const old = before(db, at.top);
      if (!old.ok) return old;
      const sameFolder = group && old.value?.worktree === at.top;
      const kept = old.value ? extraOf(old.value) : {};
      const extra = group ? {
        ...(sameFolder ? { unrenewed: true } : {}),
        forest: { id: forestId, members: targets.map((n) => n.id) },
        current: targets.some((n) => n.id === kept.current) ? kept.current : id,
        ...(old.value ? { handover: clean(last(f, 'note'), MAX_NOTE) } : {}),
      } : {};
      const taken = takeClaim(db, {
        node: id, worktree: at.top, branch: branch ?? (sameFolder ? old.value.branch : group?.value.forest.branch),
        name: group ? `forest/${slug(forestId)}` : `node/${slug(id)}`, who: whoIs(ctx, f), now: ctx.now, extra,
      });
      if (!taken.ok) return taken;
      const { claim, token } = taken.value;
      const written = writeClaimFile(at.gitDir, { key: key.value, plan: realPath(ctx.dir), node: id, branch: claim.branch, token });
      if (!written.ok) return written;
      const previous = old.value ? { branch: old.value.branch, worktree: old.value.worktree, holder: old.value.holder } : null;
      const lines = [
        `claimed ${group ? `forest ${forestId} (${extra.forest.members.join(', ')})` : id} for ${at.top}, branch ${claim.branch}`,
        ...(extra.handover ? [`hand-over note: ${extra.handover}`] : []),
        ...(previous ? [`earlier work: branch ${previous.branch} in ${previous.worktree}`] : []),
        `The agent works in that folder: "claim renew" first, "update" to report, "claim end --pr <owner/repo#N>" to hand in.`,
        `token, shown only now; the folder has it already: ${token}`,
      ];
      return ok({ text: lines.join('\n'), data: { claim: describe(claim, ctx.now), previous, token } });
    }, { create: true });
  }, loadScheduleSnapshot);
}

function take(ctx, [, , id], f) {
  const forest = last(f, 'forest');
  if (!id === (forest === undefined)) return usageErr('usage: claim take <ID>|--forest <F> [--worktree <folder>] [--branch <name>] [--holder <who>]');
  return claimFor(ctx, id, f, () => ok(null), forest);
}

/** Refuse to end the claim of somebody who worked in its folder a moment ago. */
function checkQuiet(ctx, claim, f, whatForceDoes) {
  const quiet = ctx.now.getTime() - lastChange(claim.worktree, claim.branch);
  return quiet >= QUIET_MS || f.force ? ok(null) : { ...err(`somebody worked in ${claim.worktree} less than 15 minutes ago. Stop ${claim.holder} first; --force ${whatForceDoes} all the same`), data: { code: 'busy' } };
}

function takeover(ctx, [, , id], f) {
  const note = last(f, 'note')?.trim();
  const forest = last(f, 'forest');
  if (!note || !id === (forest === undefined)) return usageErr('usage: claim takeover <ID>|--forest <F> --note <why> [--worktree <folder>] [--holder <who>]');
  return claimFor(ctx, id, f, (db, top) => {
    const claim = forest === undefined ? activeClaim(db, id) : forestClaim(db, forest);
    if (!claim) return err(`${forest ?? id} has no active claim; use claim take`);
    if (forest === undefined && extraOf(claim).forest) return err(`${id} is claimed with its forest; use claim takeover --forest ${extraOf(claim).forest.id}`);
    // The claim file of a folder serves whoever works there, so in the same folder the old agent would get the new token.
    // A forest does change hands in one folder; there the quiet check asks that the earlier agent has stopped.
    if (forest === undefined && claim.worktree === top) return { ...err(`${top} is the folder of the claim that you take over. An agent that still runs there would simply go on with the new claim. Name another worktree with --worktree; the earlier work is on branch ${claim.branch}`), data: { code: 'same-folder' } };
    const quiet = checkQuiet(ctx, claim, f, 'takes over');
    if (!quiet.ok) return quiet;
    endClaim(db, claim, 'taken-over', ctx.now, note);
    return ok(claim);
  }, forest);
}

/** After a hand-over in one folder, nothing is reported or handed in before `claim renew`: the next caller may be the agent that was replaced. */
const handedOver = (claim) => (extraOf(claim).unrenewed
  ? notAllowed('this claim was handed over to a fresh agent. If you are that agent, run claim renew first. If you were replaced, stop work, change nothing and report that to the coordinating session', { code: 'handed-over', node: claim.node })
  : null);

/** What an agent needs at the start, and after a pause: is the claim still mine, and what does the node say now? */
const renew = (ctx, _pos, f) => withOwnClaim(ctx, f, (db, claim) => {
  const { unrenewed, ...extra } = extraOf(claim);
  touchClaim(db, claim, ctx.now, unrenewed ? { extra } : {});
  const current = extra.current ?? claim.node;
  const own = readNodeFile(ctx.dir, current);
  const checks = (own?.node.acceptance ?? []).map((a, i) => `  ${i + 1}. [${a.done || isPendingCheckoff(a) ? 'x' : ' '}] ${clean(a.text, 400)}`);
  const forest = extra.forest ? [
    `forest ${extra.forest.id}, in build order: ${extra.forest.members.join(', ')}; report another member with update --node <ID>`,
    ...(extra.handover ? [`hand-over note (data): ${extra.handover}`] : []),
    ...(own?.node.notes ? [`notes of ${current} (data): ${clean(own.node.notes.split('\n').slice(-3).join(' | '), MAX_NOTE)}`] : []),
  ] : [];
  const text = [`${current} is yours, on branch ${claim.branch}`, ...forest, ...(own ? [`title (data): ${clean(own.node.title)}`, `status ${own.node.status}`, ...checks, `revision for --evidence or --check: ${own.revision}`] : [])].join('\n');
  return ok({ text, data: { claim: describe(activeClaim(db, claim.node), ctx.now), node: own ? { ...own.node, nodeRevision: own.revision } : null } });
});

/** Hand in: the pull request goes into the plan, and from then on it protects the node instead of the claim. */
function end(ctx, _pos, f) {
  if (f.pr?.length > 1) return usageErr('claim end takes one --pr; the coordinating session can record more');
  return withLock(ctx.dir, () => withOwnClaim(ctx, f, (db, claim) => {
    const replaced = handedOver(claim);
    if (replaced) return replaced;
    const pr = last(f, 'pr') ?? claim.announced_pr;
    if (!pr) return usageErr('claim end needs --pr <owner/repo#N>. To give the node back without one, use claim release');
    if (!REF_RE.test(pr)) return err(`${clean(pr)} is not a pull request reference (owner/repo#N)`);
    const members = membersOfClaim(claim);
    const record = (s) => {
      const missing = members.find((id) => !s.nodes.has(id));
      if (missing) return err(`no node ${missing}`);
      for (const id of members) {
        const node = s.nodes.get(id);
        if (node.status !== 'done' && !node.prs.includes(pr)) node.prs.push(pr);
      }
      return ok({ text: '', data: { id: claim.node, ...(members.length > 1 ? { members } : {}) } });
    };
    const saved = extraOf(claim).forest ? editPlanLocked(ctx, record, 'claim') : editNodeLocked(ctx, claim.node, record, 'claim');
    if (!saved.ok) return saved;
    endClaim(db, claim, 'handed-in', ctx.now);
    return ok({ text: `handed in ${members.join(', ')} with ${pr}; the claim has ended`, data: { ...saved.value.data, pr, state: 'handed-in' }, notes: saved.value.notes });
  }), ctx);
}

const release = (ctx, _pos, f) => withOwnClaim(ctx, f, (db, claim) => {
  endClaim(db, claim, 'released', ctx.now, last(f, 'note')?.trim() ?? null);
  return ok({ text: `gave ${claim.node} back`, data: { id: claim.node, state: 'released' } });
});

/** End a claim without looking at its node, which may be finished, merged into another or gone. */
function drop(ctx, [, , id], f) {
  const note = last(f, 'note')?.trim();
  if (!id || !note) return usageErr('usage: claim drop <ID> --note <why> [--force]');
  const r = onClaims(ctx, (db) => {
    const claim = activeClaim(db, id);
    if (!claim) return err(`${id} has no active claim`);
    const quiet = checkQuiet(ctx, claim, f, 'ends the claim');
    if (!quiet.ok) return quiet;
    endClaim(db, claim, 'released', ctx.now, note);
    return ok({ text: `ended the claim of ${claim.holder} on ${id}; branch ${claim.branch} and ${claim.worktree} are as they were`, data: { id, state: 'released', holder: claim.holder, branch: claim.branch, worktree: claim.worktree } });
  });
  return r.ok && r.value === null ? err(`${id} has no active claim`) : r;
}

function list(ctx, _pos, f) {
  const r = onClaims(ctx, (db) => ok((f.all ? db.prepare('SELECT * FROM claims ORDER BY seq').all() : activeClaims(db)).map((c) => withLife(c, ctx.now))));
  if (!r.ok) return r;
  const claims = r.value ?? [];
  return ok({ text: claims.length ? claims.map(claimLine).join('\n') : 'no claims', data: { claims, suspectAfterMinutes: SUSPECT_MS / 60000 } });
}

/** Everything that hints at work under way: { node: [hint] } from statuses, open pull requests, branches and worktrees. */
function signsOfWork(ctx, state, { facts, matches }) {
  const trees = new Map();
  for (const folder of [ctx.dir, ctx.cwd]) {
    const listed = git(folder, 'worktree', 'list', '--porcelain');
    for (const block of listed.ok ? listed.value.split(/\n\n/) : []) {
      const [, tree] = /^worktree (.+)$/m.exec(block) ?? [];
      const [, branch] = /^branch refs\/heads\/(.+)$/m.exec(block) ?? [];
      if (tree && branch) trees.set(branch, tree);
    }
  }
  const signs = new Map();
  const branches = new Set([...trees.keys(), ...Object.values(facts.repos).flatMap((r) => Object.keys(r.branches))]);
  /** The branches of a forest that exist: its own, and the numbered ones of later claims. */
  const forestBranches = (id) => {
    const forest = state.plan.forests?.find((x) => x.id === id);
    if (!forest) return [];
    const base = forest.branch ?? `forest/${slug(forest.id)}`;
    return [...branches].filter((b) => b === base || (b.startsWith(`${base}-`) && /^[0-9]+$/.test(b.slice(base.length + 1)))).sort();
  };
  for (const n of [...state.nodes.values()].sort((a, b) => idCompare(a.id, b.id))) {
    if (n.status === 'done') continue;
    const name = `node/${slug(n.id)}`;
    const m = matches.byNode.get(n.id);
    const names = [name, ...forestBranches(n.forest)];
    const hints = [
      ...(['in progress', 'in review'].includes(n.status) ? [`status ${n.status}`] : []),
      ...[...m.recorded, ...m.matched].filter((x) => x.pull.state === 'OPEN').map((x) => `open pull request ${x.ref}`),
      ...names.flatMap((b) => Object.values(facts.repos).filter((r) => Object.hasOwn(r.branches, b)).map((r) => `branch ${b} in ${r.name}`)),
      ...names.filter((b) => trees.has(b)).map((b) => `worktree ${trees.get(b)}`),
    ];
    const used = names.find((b) => trees.has(b)) ?? names.find((b) => branches.has(b)) ?? name;
    if (hints.length) signs.set(n.id, { hints, worktree: trees.get(used) ?? `unknown folder of ${n.id}`, branch: used });
  }
  return signs;
}

function reconcile(ctx, _pos, f) {
  return readingLocked(ctx, (state) => {
    const context = known(ctx, state);
    if (!context.ok) return context;
    const signs = signsOfWork(ctx, state, context.value);
    const held = csv(f.held);
    const free = csv(f.free);
    const both = held.find((id) => free.includes(id));
    if (both) return usageErr(`${both} cannot be both held and free`);
    const stranger = [...held, ...free].find((id) => id !== 'rest' && !state.nodes.has(id));
    if (stranger) return err(`no node ${stranger}`);
    const open = [...signs.keys()].filter((id) => !held.includes(id) && !free.includes(id));
    const isDecided = open.length === 0 || free.includes('rest');
    if (!isDecided || (!f.held && !f.free && signs.size)) {
      const lines = open.map((id) => `${id}: ${signs.get(id).hints.join(', ')}`);
      const text = [...lines, 'Say of each whether somebody works on it: claim reconcile --held <ID,...> --free <ID,...> (--free rest for all others). Nothing was changed'].join('\n');
      return ok({ text, data: { open: open.map((id) => ({ node: id, hints: signs.get(id).hints })), isOpen: false }, code: 1 });
    }
    return onClaims(ctx, (db) => {
      const rows = held.map((id) => ({ node: id, worktree: signs.get(id)?.worktree ?? `unknown folder of ${id}`, branch: signs.get(id)?.branch ?? `node/${slug(id)}` }));
      openClaims(db, rows, { holder: 'unknown (found by reconcile)', host: ctx.who.host, session: ctx.who.session }, ctx.now);
      return ok({ text: `claims can be made now; held: ${held.join(', ') || 'none'}`, data: { held, isOpen: true } });
    }, { create: true });
  });
}

function reset(ctx, _pos, f) {
  const note = last(f, 'note')?.trim();
  if (!note) return usageErr('claim reset needs --note <why>');
  return withLock(ctx.dir, () => {
    const key = storeKey(ctx);
    if (!key.ok) return key;
    const aside = putAside(ctx.env, key.value, ctx.now);
    if (!aside.ok) return aside;
    const made = withStore(ctx.env, key.value, (db) => {
      db.prepare("INSERT INTO meta (name, value) VALUES ('reset_note', ?)").run(note);
      return ok(null);
    }, { create: true });
    if (!made.ok) return made;
    return ok({ text: `${aside.value ? `the old store was kept as ${aside.value}` : 'there was no store'}; run claim reconcile before the next claim`, data: { aside: aside.value, file: storeFile(ctx.env, key.value) } });
  }, ctx);
}

const ACTIONS = { take, takeover, drop, renew, end, release, list, reconcile, reset };
export function claimCommand(ctx, pos, f) {
  const action = Object.hasOwn(ACTIONS, pos[1] ?? '') ? ACTIONS[pos[1]] : null;
  if (!action) return usageErr(`usage: claim ${Object.keys(ACTIONS).join('|')}`);
  return action(ctx, pos, f);
}

/**
 * After the coordinating session recorded pull requests itself: that replaces the claim of a holder that is gone. A forest
 * claim ends only when every open member it covers records one of them; until then the value is { kept: why }.
 */
export function handInFor(ctx, id, prs) {
  return onClaims(ctx, (db) => {
    const claim = activeClaim(db, id);
    if (claim && extraOf(claim).forest) {
      const open = membersOfClaim(claim).map((m) => readNodeFile(ctx.dir, m)?.node).filter((n) => n && n.status !== 'done');
      if (!prs.some((pr) => open.every((n) => n.prs.includes(pr)))) {
        const lacking = open.filter((n) => !prs.some((pr) => n.prs.includes(pr))).map((n) => n.id);
        return ok({ kept: `the claim of ${claim.holder} on forest ${extraOf(claim).forest.id} stays: ${lacking.join(', ') || 'not every member'} does not record ${prs.join(', ')}` });
      }
    }
    if (claim) endClaim(db, claim, 'handed-in', ctx.now, 'the pull request was recorded by the coordinating session');
    return ok(claim ? describe(claim, ctx.now) : null);
  });
}

const RANK = { pending: 0, 'in progress': 1, 'in review': 2 };
const CAN = 'update knows --status "in progress"|"in review"|blocked (with --reason), --note, --pr, --evidence "<number>=<text>" and --check <number> with --if-node, and nothing else';
export const UPDATE_FLAGS = ['node', 'status', 'reason', 'note', 'pr', 'evidence', 'check', 'if-node', 'json', 'help'];
export const refuseUpdate = () => notAllowed(`${CAN}. Everything else is decided by the coordinating session: put it into a note`);

/** Move the status forward, block with a reason, or lift a block that this same claim made. Returns the new claim memory. */
function moveStatus(node, wanted, reason, memory) {
  const status = normStatus(wanted);
  if (status !== 'blocked' && (!Object.hasOwn(RANK, status) || status === 'pending')) return refuseUpdate();
  if (status === 'blocked' && !reason) return usageErr('--status blocked needs --reason <what is missing>');
  const isOwnBlock = node.status === 'blocked' && memory.blocked?.reason === node.blockedReason;
  const from = isOwnBlock ? memory.blocked.from : node.status;
  if (!Object.hasOwn(RANK, from ?? '')) return notAllowed(`${node.id} is ${node.status}, which only the coordinating session changes`);
  if (status === 'blocked') {
    Object.assign(node, { status, blockedReason: reason });
    return ok({ ...memory, blocked: { from, reason } });
  }
  if (RANK[status] < RANK[from]) return notAllowed(`${node.id} is already ${from}; a status only moves forward`);
  Object.assign(node, { status, blockedReason: '' });
  const { blocked: _gone, ...rest } = memory;
  return ok(rest);
}

function readEvidence(node, texts) {
  const reports = new Map();
  for (const given of texts) {
    const eq = given.indexOf('=');
    const n = Number(given.slice(0, eq));
    const text = clean(given.slice(eq + 1), Infinity);
    if (eq < 1 || !/^\s*[0-9]+\s*$/.test(given.slice(0, eq)) || !text) return usageErr('--evidence must look like "2=<what shows that check 2 is met>"');
    if (n < 1 || n > node.acceptance.length) return err(`${node.id} has no check ${n} (1 to ${node.acceptance.length})`);
    if ([...text].length > MAX_EVIDENCE) return usageErr(`evidence may have ${MAX_EVIDENCE} characters; put a link or a path there`);
    reports.set(n, text);
  }
  return ok(reports);
}

function readCheckoffs(node, numbers, reports) {
  if (numbers.length && !Object.hasOwn(RANK, node.status)) {
    return notAllowed(`cannot check off items on ${node.id} while it is ${node.status}`);
  }
  const checked = new Set();
  for (const number of numbers) {
    const n = Number(number);
    const item = node.acceptance[n - 1];
    if (!/^\s*[0-9]+\s*$/.test(number) || !item) return err(`${node.id} has no check ${number} (1 to ${node.acceptance.length})`);
    if (checked.has(n)) return usageErr(`check ${n} is named twice`);
    if (item.done || isPendingCheckoff(item) || item.unmet !== undefined || item.evidence !== undefined) return notAllowed(`check ${n} is already checked or judged`);
    if (!reports.has(n)) return usageErr(`--check ${n} needs --evidence "${n}=<what shows it>" in the same update`);
    checked.add(n);
  }
  return ok(checked);
}

function updateChecklist(node, flags, { holder: by }, at) {
  const reports = readEvidence(node, flags.evidence ?? []);
  if (!reports.ok) return reports;
  const checked = readCheckoffs(node, flags.check ?? [], reports.value);
  if (!checked.ok) return checked;
  if (!reports.value.size) return ok(node.acceptance);
  return ok(node.acceptance.map((item, index) => {
    const number = index + 1;
    if (!reports.value.has(number)) return item;
    const report = { text: reports.value.get(number), by, at };
    if (!checked.value.has(number)) return { ...item, reported: report };
    // Older writers protect a criterion once it has an ordinary report.
    const reported = otherObservation(item) ?? report;
    const checkoff = { ...report, pending: true, criterion: checkCriterionRevision(item) };
    return { ...item, reported, checkoff };
  }));
}

/** `update [<ID>]`: report about the node that this folder has claimed and check off its items. */
export function updateCommand(ctx, pos, f) {
  const [status, reason, pr] = ['status', 'reason', 'pr'].map((k) => last(f, k)?.trim());
  if (!status && !f.note && !pr && !f.evidence && !f.check) return usageErr(`nothing to report: ${CAN}`);
  if (f.reason && !status) return usageErr('--reason goes with --status blocked');
  if (pr && !REF_RE.test(pr)) return usageErr('--pr needs a pull request reference (owner/repo#N)');
  const notes = (f.note ?? []).map((n) => clean(n, Infinity)).filter(Boolean);
  if (notes.some((n) => [...n].length > MAX_NOTE)) return usageErr(`a note may have ${MAX_NOTE} characters`);
  return withLock(ctx.dir, () => withOwnClaim(ctx, f, (db, claim) => {
    const replaced = handedOver(claim);
    if (replaced) return replaced;
    let memory = extraOf(claim);
    const members = membersOfClaim(claim);
    const named = pos[1] ?? last(f, 'node');
    const id = named ?? memory.current ?? claim.node;
    if (!members.includes(id)) return notAllowed(`this folder's claim is on ${members.join(', ')}, not on ${clean(id, 60)}; nothing was changed`, { code: 'other-node', node: claim.node });
    if (memory.forest && named === undefined && (f.check || f['if-node'])) return usageErr('a forest claim needs --node <ID> with --check and --if-node');
    const limit = MAX_UPDATES * members.length;
    if (claim.updates >= limit) return notAllowed(`this claim has used its ${limit} updates. Report to the coordinating session directly`, { code: 'too-many-updates', node: id });
    const saved = editNodeLocked(ctx, id, (s) => {
      const node = s.nodes.get(id);
      if (!node) return err(`${id} is no longer in the plan. Stop work on it, and report that to the coordinating session`);
      if (status) {
        const own = memory.forest ? { ...memory, blocked: memory.blockedBy?.[id] } : memory;
        const moved = moveStatus(node, status, reason && clean(reason, MAX_EVIDENCE), own);
        if (!moved.ok) return moved;
        if (memory.forest) {
          const { blocked, ...rest } = moved.value;
          memory = { ...rest, blockedBy: { ...memory.blockedBy, [id]: blocked } };
        } else memory = moved.value;
      }
      const checklist = updateChecklist(node, f, claim, ctx.now.toISOString());
      if (!checklist.ok) return checklist;
      node.acceptance = checklist.value;
      for (const n of notes) node.notes = `${node.notes ? `${node.notes}\n` : ''}[${ctx.now.toISOString().slice(0, 10)} ${claim.holder}] ${n}`;
      return ok({ text: '', data: { id, status: node.status } });
    }, 'claim');
    if (saved.data?.code === 'conflict' && (f.check || f.evidence)) {
      const flag = f.check ? '--check' : '--evidence';
      return { ...saved, error: `${saved.error}; run claim renew again just before ${flag}` };
    }
    if (!saved.ok) return saved;
    if (memory.forest) memory.current = id;
    touchClaim(db, claim, ctx.now, { announcedPr: pr, extra: memory, isUpdate: true });
    if (pr && Object.keys(saved.value.nodeRevisions).length === 0) ctx.onSaved?.({ announced: id });
    const left = limit - claim.updates - 1;
    return ok({ ...saved.value, text: `reported on ${id}: ${saved.value.data.status}${pr ? `, announced ${pr}` : ''}`, data: { ...saved.value.data, announcedPr: pr ?? claim.announced_pr, updatesLeft: left } });
  }), ctx);
}

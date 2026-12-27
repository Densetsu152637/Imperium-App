// The commands around claims: claim take, renew, end, release, takeover, drop, list, reconcile, reset, and `update`, with which an
// agent reports about its own node. Locks are always taken in one order: the plan, then the claim store.
import fs from 'node:fs';
import path from 'node:path';
import { activeClaim, activeClaims, claimByToken, describe, endClaim, MAX_UPDATES, openClaims, SUSPECT_MS, takeClaim, touchClaim } from './claims.mjs';
import { git, realPath, worktreeOf } from './git.mjs';
import { gatesHolding } from './graph.mjs';
import { normStatus } from './ops.mjs';
import { attempt, err, idCompare, ok, usageErr } from './result.mjs';
import { notAllowed } from './rights.mjs';
import { REF_RE } from './schema.mjs';
import { editNodeLocked, readingLocked } from './snapshot.mjs';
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
function obstacle(state, node, { facts, policy }) {
  if (['done', 'blocked', 'owner-deferred'].includes(node.status)) return `its status is ${node.status}`;
  if (node.kind === 'unrefined') return 'it is unrefined';
  const [gate] = gatesHolding(state.plan, node);
  if (gate) return `gate ${gate.id} holds it`;
  const at = startable(state, node, facts, policy);
  return at.ok ? null : `${at.dep ? `it waits for ${at.dep}: ` : ''}${at.detail} [${at.code}]`;
}

/** Claim for a folder: checks the node and the folder, then stores the claim and puts its file into the folder's Git data. */
function claimFor(ctx, id, f, before) {
  const folder = path.resolve(ctx.cwd, last(f, 'worktree') ?? '.');
  const place = fs.existsSync(folder) ? worktreeOf(folder) : ok(null);
  if (!place.ok) return place;
  const at = place.value;
  if (!at) return err(`${folder} is not in a Git worktree; create the node's worktree first`);
  if (ctx.live && realPath(ctx.live.worktree) === at.top) return err('the live plan folder is not a place to work in; name the worktree of the node');
  const branch = last(f, 'branch');
  if (branch !== undefined && !git(at.top, 'check-ref-format', '--branch', branch).ok) return usageErr('--branch needs a branch name');
  return readingLocked(ctx, (state) => {
    const node = state.nodes.get(id);
    if (!node) return err(`no node ${id}`);
    const context = known(ctx, state);
    if (!context.ok) return context;
    const why = obstacle(state, node, context.value);
    if (why) return { ...err(`${id} cannot be claimed: ${why}`), data: { code: 'not-startable' } };
    const key = storeKey(ctx);
    if (!key.ok) return key;
    return withStore(ctx.env, key.value, (db) => {
      const old = before(db, at.top);
      if (!old.ok) return old;
      const taken = takeClaim(db, { node: id, worktree: at.top, branch, name: `node/${slug(id)}`, who: whoIs(ctx, f), now: ctx.now });
      if (!taken.ok) return taken;
      const { claim, token } = taken.value;
      const written = writeClaimFile(at.gitDir, { key: key.value, plan: realPath(ctx.dir), node: id, branch: claim.branch, token });
      if (!written.ok) return written;
      const previous = old.value ? { branch: old.value.branch, worktree: old.value.worktree, holder: old.value.holder } : null;
      const lines = [
        `claimed ${id} for ${at.top}, branch ${claim.branch}`,
        ...(previous ? [`earlier work: branch ${previous.branch} in ${previous.worktree}`] : []),
        `The agent works in that folder: "claim renew" first, "update" to report, "claim end --pr <owner/repo#N>" to hand in.`,
        `token, shown only now; the folder has it already: ${token}`,
      ];
      return ok({ text: lines.join('\n'), data: { claim: describe(claim, ctx.now), previous, token } });
    }, { create: true });
  });
}

const take = (ctx, [, , id], f) => (id ? claimFor(ctx, id, f, () => ok(null)) : usageErr('usage: claim take <ID> [--worktree <folder>] [--branch <name>] [--holder <who>]'));

/** Refuse to end the claim of somebody who worked in its folder a moment ago. */
function checkQuiet(ctx, claim, f, whatForceDoes) {
  const quiet = ctx.now.getTime() - lastChange(claim.worktree, claim.branch);
  return quiet >= QUIET_MS || f.force ? ok(null) : { ...err(`somebody worked in ${claim.worktree} less than 15 minutes ago. Stop ${claim.holder} first; --force ${whatForceDoes} all the same`), data: { code: 'busy' } };
}

function takeover(ctx, [, , id], f) {
  const note = last(f, 'note')?.trim();
  if (!id || !note) return usageErr('usage: claim takeover <ID> --note <why> [--worktree <folder>] [--holder <who>]');
  return claimFor(ctx, id, f, (db, top) => {
    const claim = activeClaim(db, id);
    if (!claim) return err(`${id} has no active claim; use claim take`);
    // The claim file of a folder serves whoever works there, so in the same folder the old agent would get the new token.
    if (claim.worktree === top) return { ...err(`${top} is the folder of the claim that you take over. An agent that still runs there would simply go on with the new claim. Name another worktree with --worktree; the earlier work is on branch ${claim.branch}`), data: { code: 'same-folder' } };
    const quiet = checkQuiet(ctx, claim, f, 'takes over');
    if (!quiet.ok) return quiet;
    endClaim(db, claim, 'taken-over', ctx.now, note);
    return ok(claim);
  });
}

/** What an agent needs at the start, and after a pause: is the claim still mine, and what does the node say now? */
const renew = (ctx, _pos, f) => withOwnClaim(ctx, f, (db, claim) => {
  touchClaim(db, claim, ctx.now);
  const own = readNodeFile(ctx.dir, claim.node);
  const checks = (own?.node.acceptance ?? []).map((a, i) => `  ${i + 1}. [${a.done ? 'x' : ' '}] ${clean(a.text, 400)}`);
  const text = [`${claim.node} is yours, on branch ${claim.branch}`, ...(own ? [`title (data): ${clean(own.node.title)}`, `status ${own.node.status}`, ...checks, `revision for --evidence: ${own.revision}`] : [])].join('\n');
  return ok({ text, data: { claim: describe(activeClaim(db, claim.node), ctx.now), node: own ? { ...own.node, nodeRevision: own.revision } : null } });
});

/** Hand in: the pull request goes into the plan, and from then on it protects the node instead of the claim. */
function end(ctx, _pos, f) {
  if (f.pr?.length > 1) return usageErr('claim end takes one --pr; the coordinating session can record more');
  return withLock(ctx.dir, () => withOwnClaim(ctx, f, (db, claim) => {
    const pr = last(f, 'pr') ?? claim.announced_pr;
    if (!pr) return usageErr('claim end needs --pr <owner/repo#N>. To give the node back without one, use claim release');
    if (!REF_RE.test(pr)) return err(`${clean(pr)} is not a pull request reference (owner/repo#N)`);
    const saved = editNodeLocked(ctx, claim.node, (s) => {
      s.nodes.get(claim.node)?.prs.push(pr);
      return s.nodes.has(claim.node) ? ok({ text: '', data: { id: claim.node } }) : err(`no node ${claim.node}`);
    });
    if (!saved.ok) return saved;
    endClaim(db, claim, 'handed-in', ctx.now);
    return ok({ text: `handed in ${claim.node} with ${pr}; the claim has ended`, data: { ...saved.value.data, pr, state: 'handed-in' }, notes: saved.value.notes });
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
  for (const n of [...state.nodes.values()].sort((a, b) => idCompare(a.id, b.id))) {
    if (n.status === 'done') continue;
    const name = `node/${slug(n.id)}`;
    const m = matches.byNode.get(n.id);
    const hints = [
      ...(['in progress', 'in review'].includes(n.status) ? [`status ${n.status}`] : []),
      ...[...m.recorded, ...m.matched].filter((x) => x.pull.state === 'OPEN').map((x) => `open pull request ${x.ref}`),
      ...Object.values(facts.repos).filter((r) => Object.hasOwn(r.branches, name)).map((r) => `branch ${name} in ${r.name}`),
      ...(trees.has(name) ? [`worktree ${trees.get(name)}`] : []),
    ];
    if (hints.length) signs.set(n.id, { hints, worktree: trees.get(name) ?? `unknown folder of ${n.id}`, branch: name });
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

/** After the coordinating session recorded a pull request itself: it replaces the claim of a holder that is gone. */
export function handInFor(ctx, id) {
  return onClaims(ctx, (db) => {
    const claim = activeClaim(db, id);
    if (claim) endClaim(db, claim, 'handed-in', ctx.now, 'the pull request was recorded by the coordinating session');
    return ok(claim ? describe(claim, ctx.now) : null);
  });
}

const RANK = { pending: 0, 'in progress': 1, 'in review': 2 };
const CAN = 'update knows --status "in progress"|"in review"|blocked (with --reason), --note, --pr, --evidence "<number>=<text>" with --if-node, and nothing else';
export const UPDATE_FLAGS = ['status', 'reason', 'note', 'pr', 'evidence', 'if-node', 'json', 'help'];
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

function addEvidence(node, texts, by, at) {
  for (const given of texts) {
    const eq = given.indexOf('=');
    const n = Number(given.slice(0, eq));
    const text = clean(given.slice(eq + 1), Infinity);
    if (eq < 1 || !/^\s*[0-9]+\s*$/.test(given.slice(0, eq)) || !text) return usageErr('--evidence must look like "2=<what shows that check 2 is met>"');
    if (n < 1 || n > node.acceptance.length) return err(`${node.id} has no check ${n} (1 to ${node.acceptance.length})`);
    if ([...text].length > MAX_EVIDENCE) return usageErr(`evidence may have ${MAX_EVIDENCE} characters; put a link or a path there`);
    node.acceptance[n - 1] = { ...node.acceptance[n - 1], reported: { text, by, at } };
  }
  return ok(null);
}

/** `update [<ID>]`: report about the node that this folder has claimed. */
export function updateCommand(ctx, pos, f) {
  const [status, reason, pr] = ['status', 'reason', 'pr'].map((k) => last(f, k)?.trim());
  if (!status && !f.note && !pr && !f.evidence) return usageErr(`nothing to report: ${CAN}`);
  if (f.reason && !status) return usageErr('--reason goes with --status blocked');
  if (pr && !REF_RE.test(pr)) return usageErr('--pr needs a pull request reference (owner/repo#N)');
  const notes = (f.note ?? []).map((n) => clean(n, Infinity)).filter(Boolean);
  if (notes.some((n) => [...n].length > MAX_NOTE)) return usageErr(`a note may have ${MAX_NOTE} characters`);
  return withLock(ctx.dir, () => withOwnClaim(ctx, f, (db, claim) => {
    if (pos[1] !== undefined && pos[1] !== claim.node) return notAllowed(`this folder's claim is on ${claim.node}, not on ${clean(pos[1], 60)}; nothing was changed`, { code: 'other-node', node: claim.node });
    if (claim.updates >= MAX_UPDATES) return notAllowed(`this claim has used its ${MAX_UPDATES} updates. Report to the coordinating session directly`, { code: 'too-many-updates', node: claim.node });
    let memory = attempt(() => JSON.parse(claim.extra)).value ?? {};
    const saved = editNodeLocked(ctx, claim.node, (s) => {
      const node = s.nodes.get(claim.node);
      if (!node) return err(`${claim.node} is no longer in the plan. Stop work on it, and report that to the coordinating session`);
      if (status) {
        const moved = moveStatus(node, status, reason && clean(reason, MAX_EVIDENCE), memory);
        if (!moved.ok) return moved;
        memory = moved.value;
      }
      const evidence = addEvidence(node, f.evidence ?? [], claim.holder, ctx.now.toISOString());
      if (!evidence.ok) return evidence;
      for (const n of notes) node.notes = `${node.notes ? `${node.notes}\n` : ''}[${ctx.now.toISOString().slice(0, 10)} ${claim.holder}] ${n}`;
      return ok({ text: '', data: { id: claim.node, status: node.status } });
    });
    // --evidence needs the revision of now, and the agent's own earlier update moved it.
    if (saved.data?.code === 'conflict' && f.evidence?.length) return { ...saved, error: `${saved.error}; run claim renew again just before --evidence` };
    if (!saved.ok) return saved;
    touchClaim(db, claim, ctx.now, { announcedPr: pr, extra: memory, isUpdate: true });
    if (pr && Object.keys(saved.value.nodeRevisions).length === 0) ctx.onSaved?.({ announced: claim.node });
    const left = MAX_UPDATES - claim.updates - 1;
    return ok({ ...saved.value, text: `reported on ${claim.node}: ${saved.value.data.status}${pr ? `, announced ${pr}` : ''}`, data: { ...saved.value.data, announcedPr: pr ?? claim.announced_pr, updatesLeft: left } });
  }), ctx);
}

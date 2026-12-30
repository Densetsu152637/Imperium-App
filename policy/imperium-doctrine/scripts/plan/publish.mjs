// `publish` brings the live plan back to Git in batches: one commit for each batch on top of the target branch, pushed to
// one branch of its own, with one pull request. Nothing is ever forced, and no other branch is written.
//
// The publish lock is held from the first step to the last, so there is one publisher at a time on all hosts. The plan lock
// is held without a gap from the comparison until HEAD has moved, and never while the network is used. If anything stops the
// run, the live plan stays usable and the next run goes on from there.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { git, gitWith, repositoryAround } from './git.mjs';
import { runGh } from './github.mjs';
import { appendHistory, readHistory } from './history.mjs';
import { isPrimary } from './live-primary.mjs';
import { changedFields, decide, differing } from './merge3.mjs';
import { resolveOrigin } from './origin.mjs';
import { batchesOf, broughtBy, commitFiles, contentsOf, dropDamagedBatches, fieldReader, filesAt, filesOnDisk, homeOf, isAncestor, judgeFiles, labelOf, ownCommits, refsNow, settledOf, strangersIn, wayOf } from './plan-git.mjs';
import { attempt, err, idCompare, ok, usageErr } from './result.mjs';
import { nodeRevision } from './revision.mjs';
import { stateDir } from './state.mjs';
import { commitChanges, holdLock, nodeFile, slug, withLock } from './store.mjs';
import { clean, showPair } from './text.mjs';
import { sweepTemps } from './transaction.mjs';

const CONFLICT_EXIT = 5;
const NETWORK_MS = 120000;
/** Longest list of IDs in a pull request, in characters: Windows takes about 32,000 for a whole command line. */
const MAX_LIST = 6000;
const FIELD_RE = /^[A-Za-z]{1,40}$/;
const last = (f, k) => f[k]?.at(-1);
const count = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;

/** One publisher (or adopt, or verify) at a time. The lock follows the rules of the plan lock. */
export const holdPublishLock = (ctx, fn) => holdLock(path.join(stateDir(ctx.env), `${ctx.live.key}.publish.lock`), fn, {
  lockWaitMs: 1000, busy: (pid) => `the plan is being published by ${pid ? `process ${pid}` : 'another process'}; wait until it has finished`,
});

const branchOf = (live) => `plan/${live.name}-batch`;

function hasDirectHead(worktree) {
  const at = repositoryAround(worktree);
  if (!at) return false;
  const head = path.join(at.gitDir, 'HEAD');
  // A regular file with an object ID is a detached HEAD. Git handles other storage and legacy symlink symrefs.
  const direct = attempt(() => fs.lstatSync(head).isFile() && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(fs.readFileSync(head, 'utf8').trim()));
  if (direct.ok && direct.value) return true;
  const symbolic = git(worktree, 'symbolic-ref', '--quiet', 'HEAD');
  return !symbolic.ok && symbolic.status === 1;
}

function requireDetached(live, { pushed = false } = {}) {
  if (isPrimary(live)) return { ...err('publish is unavailable for a live plan in the primary checkout'), data: { code: 'publish-primary' } };
  if (hasDirectHead(live.worktree)) return ok(null);
  const outcome = pushed ? 'The batch is on the remote. The pull request was left as it was' : 'Nothing was published';
  return { ...err(`publish needs a detached HEAD in the registered live worktree. ${outcome}`), data: { code: 'publish-attached' } };
}

/** May the plan go into this repository? Only a private one is fine without being asked for; an internal one is not. */
function checkVisibility({ gh, repo, branch }, live, f) {
  const seen = gh('repo', 'view', repo, '--json', 'visibility,defaultBranchRef');
  const about = seen.ok ? attempt(() => JSON.parse(seen.value)) : seen;
  if (!about.ok || typeof about.value?.visibility !== 'string') return err(`GitHub does not say who can read ${repo}, so nothing was published: ${clean(about.error ?? 'an answer that cannot be read')}`);
  if (about.value.visibility !== 'PRIVATE' && !f['allow-public']) return err(`${repo} is ${clean(about.value.visibility.toLowerCase(), 20)}, not private, and a plan may hold private text. Nothing was published. If everybody who can read that repository may read this plan, add --allow-public`);
  if ([live.base, about.value.defaultBranchRef?.name].includes(branch)) return err(`${branch} is the target or default branch of ${repo}; it is never written`);
  return ok(null);
}

/** Before anything changes: may we push there, what does the target branch hold, and whose is the batch branch? */
function lookAtRemote(ctx, f) {
  const { live } = ctx;
  const where = (ctx.originOf ?? resolveOrigin)(live.worktree);
  if (!where.ok) return where;
  const gh = (...args) => (ctx.github ?? runGh)(args, { timeout: NETWORK_MS });
  // With the host in the name, GH_HOST cannot send gh to another server.
  const remote = { where: where.value, repo: `github.com/${where.value.repo}`, gh, branch: branchOf(live) };
  const allowed = checkVisibility(remote, live, f);
  if (!allowed.ok) return allowed;
  const open = openPull(gh, remote.repo, remote.branch);
  if (!open.ok) return open;
  // First the end of our branch, then the target branch. If our branch is merged and deleted in between, its end is still
  // known; and if it is gone already, everything that it brought is in what is fetched now.
  const listed = gitWith(live.worktree, { timeout: NETWORK_MS }, 'ls-remote', remote.where.push, `refs/heads/${remote.branch}`);
  if (!listed.ok) return err(`the remote repository could not be read, so nothing was published: ${listed.error}`);
  const fetched = gitWith(live.worktree, { timeout: NETWORK_MS }, 'fetch', '--quiet', '--no-tags', '--no-recurse-submodules', remote.where.fetch, `+refs/heads/${live.base}:refs/remotes/origin/${live.base}`);
  if (!fetched.ok) return err(`branch ${live.base} could not be fetched, so nothing was published: ${fetched.error}`);
  const tip = /^([0-9a-f]+)\t/.exec(listed.value)?.[1] ?? null;
  const refs = refsNow(live);
  if (!refs.ok) return refs;
  // A commit that the target branch holds already is nobody's unpublished work, so it is safe to go on from it.
  const isKnown = !tip || ownCommits(live, refs.value.batches).some((c) => c.sha === tip) || (refs.value.base && isAncestor(live, tip, refs.value.base));
  if (!isKnown) return err(`branch ${remote.branch} on origin ends in ${tip.slice(0, 12)}, and that is no batch that this repository knows. Either somebody else pushed to the branch, or a pull request of an older batch was opened again. Nothing was published. Look at that commit and at its pull request. When nobody needs them, delete the branch: git push origin :${remote.branch}`);
  return ok({ ...remote, tip, open: open.value });
}

/** Push one commit to the batch branch, after asking once more where that is and who can read it. */
function pushBatch(ctx, f, remote, commit) {
  const again = (ctx.originOf ?? resolveOrigin)(ctx.live.worktree);
  if (!again.ok) return again;
  if (JSON.stringify(again.value) !== JSON.stringify(remote.where)) return err('origin leads to another address than a moment ago');
  const allowed = checkVisibility(remote, ctx.live, f);
  if (!allowed.ok) return allowed;
  const detached = requireDetached(ctx.live);
  if (!detached.ok) return detached;
  return gitWith(ctx.live.worktree, { timeout: NETWORK_MS }, 'push', '--porcelain', '--no-follow-tags', '--no-recurse-submodules', remote.where.push, `${commit}:refs/heads/${remote.branch}`);
}

function openPull(gh, repo, branch) {
  const listed = gh('pr', 'list', '--repo', repo, '--head', branch, '--state', 'open', '--json', 'number,url');
  const pulls = listed.ok ? attempt(() => JSON.parse(listed.value)) : listed;
  return pulls.ok && Array.isArray(pulls.value) ? ok(pulls.value[0] ?? null) : err(`GitHub did not list the open pull requests: ${clean(pulls.error ?? 'an answer that cannot be read')}`);
}

/** The answer of root: --take main|live for all that was asked, or main=<ID,...> and live=<ID,...>. { rest: side or null, byId: Map<ID, side>, digest }, or null. */
function readAnswer({ take = [], digest }) {
  if (take.length === 0) return digest ? usageErr('--digest belongs to an answer with --take') : ok(null);
  const answer = { rest: null, byId: new Map(), digest: digest?.at(-1).trim() ?? null };
  for (const value of take) {
    const [, side, ids] = /^(main|live)(?:=(.*))?$/s.exec(value.trim()) ?? [];
    const list = ids?.split(',').map((x) => x.trim()).filter(Boolean);
    if (!side || list?.length === 0) return usageErr('--take must look like main, live, main=<ID,...> or live=<ID,...>');
    if (!list && (answer.rest ?? side) !== side || list?.some((id) => (answer.byId.get(id) ?? side) !== side)) return usageErr('--take gives two answers for the same node');
    if (list) for (const id of list) answer.byId.set(id, side); else answer.rest = side;
  }
  return ok(answer);
}

/** What changed between two sides, by node ID: { changed, added, removed, files, fields: Map<ID, [field]>, bytes: Map<ID, Buffer> }. */
function summarize(from, to, contents) {
  const out = { changed: [], added: [], removed: [], files: [], fields: new Map(), bytes: new Map() };
  const read = fieldReader(contents);
  for (const name of differing(from, to)) {
    const [a, b] = [contents.get(from.get(name)), contents.get(to.get(name))];
    const id = labelOf(name, b, a);
    if (!name.startsWith('nodes/')) { out.files.push(name); continue; }
    (a && b ? out.changed : b ? out.added : out.removed).push(id);
    out.fields.set(id, a && b ? changedFields(read(from.get(name)), read(to.get(name))).filter((k) => FIELD_RE.test(k)).sort() : [b ? 'added' : 'removed']);
    if (a) out.bytes.set(id, a);
  }
  for (const list of [out.changed, out.added, out.removed]) list.sort(idCompare);
  return out;
}

/** Who edited a node since the state that the target branch holds. */
function actorsOf(lines, id, baseBytes) {
  const own = lines.flatMap((l) => l.nodes.filter((n) => n.id === id).map((n) => ({ actor: l.actor, after: n.after })));
  const known = baseBytes ? own.map((x) => x.after).lastIndexOf(nodeRevision(baseBytes)) : -1;
  return [...new Set(own.slice(known + 1).map((x) => clean(x.actor, 60)))].sort();
}

const total = (s) => s.changed.length + s.added.length + s.removed.length;
/** The commit message: nodes, names of fields and actors. Never text of the plan. */
function messageOf(summary, lines) {
  const rows = [...summary.fields].sort(([a], [b]) => idCompare(a, b)).map(([id, fields]) => {
    const by = actorsOf(lines, id, summary.bytes.get(id));
    return `${id}: ${fields.join(', ')}${by.length ? ` (${by.join(', ')})` : ''}`;
  });
  return `Plan update: ${count(total(summary), 'node')}\n\n${[...rows, ...summary.files.map((f) => `${f} changed`)].join('\n')}\n`;
}

/** Title and body of the pull request: counts and node IDs, nothing else of the plan. */
export function pullText(summary) {
  const list = (word, ids) => {
    let length = 0;
    const shown = ids.filter((id) => (length += id.length + 4) <= MAX_LIST).map((id) => `\`${id}\``);
    return ids.length ? [`- ${word} (${ids.length}): ${shown.join(', ')}${shown.length < ids.length ? ` and ${ids.length - shown.length} more` : ''}`] : [];
  };
  const rows = [...list('Changed', summary.changed), ...list('Added', summary.added), ...list('Removed', summary.removed), ...summary.files.map((f) => `- \`${f}\` changed`)];
  return {
    title: `Plan update: ${count(total(summary), 'node')}`,
    body: ['One batch of edits from the live plan. It holds only plan files and passed `check`.', '', ...(rows.length ? rows : ['- No difference is left; this can be closed.']), '', 'Later batches are added to this pull request until it is merged.'].join('\n'),
  };
}

const isEmpty = (v) => v === undefined || v === null || v === '' || (Array.isArray(v) && v.length === 0);
/**
 * What root is asked, once for each file: [{ name, id, main, live, fields }]. main and live are objects of fields, or null for no
 * file, and fields are the names that differ. The digest stands for exactly this list.
 */
function questionOf(names, sides, read, label) {
  const list = names.map((name) => {
    const [main, live] = [sides.base, sides.live].map((side) => read(side.get(name)));
    return { name, id: label(name), main, live, fields: changedFields(live, main).filter((k) => !isEmpty(live?.[k]) || !isEmpty(main?.[k])) };
  }).sort((a, b) => idCompare(a.id, b.id));
  const digest = createHash('sha256').update(JSON.stringify(list.map(({ name }) => [name, sides.base.get(name) ?? null, sides.live.get(name) ?? null]))).digest('hex').slice(0, 12);
  return { list, digest };
}

function missingHistoryMessage(live) {
  const shallow = git(live.worktree, 'rev-parse', '--is-shallow-repository').value;
  if (shallow === 'false') return `${live.base} was rewritten since the last publish.`;
  if (shallow === 'true') return `This shallow clone may lack the history of ${live.base} since the last publish.`;
  return `The history of ${live.base} since the last publish could not be followed.`;
}

/** The question as an error with exit code 5. why: what was wrong with an answer, if there was one. */
function ask(live, { list, digest, hasTargetHistory }, why = '') {
  const rows = list.flatMap(({ id, main, live: here, fields }) => {
    if (!main) return [`  ${id}: gone on ${live.base} | live has it`];
    const values = fields.map((k) => {
      const [there, own] = showPair(main[k], here?.[k]);
      return `  ${id} ${FIELD_RE.test(k) ? k : 'another field'}: ${live.base} ${there} | live ${here ? own : 'has no such node'}`;
    });
    return values.length ? values : [`  ${id}: the same values, written differently`];
  });
  const ids = list.map(({ id }) => id);
  const byItem = `--take main=<ID,...> --take live=<ID,...> --digest ${digest}`;
  const introduction = hasTargetHistory
    ? `somebody changed ${live.base} since the last publish: ${ids.join(', ')}. Nothing was changed. publish never takes such changes in on its own, so look at each of them:`
    : `${missingHistoryMessage(live)} Nothing was changed. Review each listed item.`;
  const instructions = hasTargetHistory
    ? `Then answer for all: publish --take main --digest ${digest} (the live plan gets what is on ${live.base}), or --take live --digest ${digest} (the live plan stays, and the next batch overwrites ${live.base}). Or node by node: ${byItem}`
    : `Choosing one side for every item can overwrite live edits or restore changes removed on ${live.base}. Answer item by item with publish ${byItem}`;
  const text = [`${why}${introduction}`, ...rows, instructions].join('\n');
  const nodes = list.map(({ id, main, live: here, fields }) => ({ id, ...(main && here ? {} : { only: main ? 'main' : 'live' }), fields: fields.map((field) => ({ field, main: main?.[field] ?? null, live: here?.[field] ?? null })) }));
  return { ...err(text), exit: CONFLICT_EXIT, data: { code: 'publish-conflict', ids, digest, nodes } };
}

/** Does the answer fit the question? Returns Map<file name, side>, or the question again. */
function fitAnswer(live, question, answer) {
  const { list, digest } = question;
  if (!answer) return list.length ? ask(live, question) : ok(new Map());
  if (list.length === 0) return err('nothing is asked any more, so there is nothing to --take. Nothing was changed; publish without it');
  if (answer.digest !== digest) return ask(live, question, answer.digest ? 'this is not what was shown when that answer was given: ' : 'an answer needs the --digest of what was shown: ');
  const stray = [...answer.byId.keys()].filter((id) => !list.some((x) => x.id === id)).map((id) => clean(id, 60));
  if (stray.length) return ask(live, question, `nothing was asked about ${stray.join(', ')}, and an ID must be written exactly: `);
  const sides = list.map((x) => [x.name, answer.byId.get(x.id) ?? answer.rest]);
  return sides.every(([, side]) => side) ? ok(new Map(sides)) : ask(live, question, 'the answer leaves some of them open: ');
}

/** Steps under the plan lock: compare, ask or check, commit, write what root took, move HEAD. Returns what there is to push. */
function prepare(ctx, answer, remote) {
  const { live } = ctx;
  const step = ctx.onStep ?? (() => {});
  step('plan locked');
  const detached = requireDetached(live);
  if (!detached.ok) return detached;
  sweepTemps(ctx.dir);
  const head = git(live.worktree, 'rev-parse', '--verify', 'HEAD^{commit}');
  const refs = head.ok ? refsNow(live) : head;
  if (!refs.ok) return refs;
  const { batches } = refs.value;
  // Without the network nobody knows what of ours has arrived, so nothing is taken in then, even if somebody has fetched.
  const target = remote ? refs.value.base : head.value;
  if (!target) return err(`branch ${live.base} is not known here`);
  const old = filesAt(live, head.value);
  const base = !old.ok || target === head.value ? old : filesAt(live, target);
  const now = base.ok ? filesOnDisk(live) : base;
  if (!now.ok) return now;
  const sides = { old: old.value, base: base.value, live: now.value };
  const read = wayOf(live, head.value, target);
  if (!read.ok) return read;
  const way = read.value;
  const pushed = !way || way.size ? broughtBy(live, ownCommits(live, batches).filter((c) => c.onBase).map((c) => c.sha)) : new Map();
  const strangers = strangersIn(ctx, sides.old, sides.live);
  const contents = contentsOf(live, Object.values(sides).flatMap((side) => [...side.values()]));
  if (!contents.ok) return contents;
  const label = (name) => labelOf(name, ...['live', 'base', 'old'].map((s) => contents.value.get(sides[s].get(name))));
  const question = { ...questionOf(decide({ ...sides, way, pushed }).asked, sides, fieldReader(contents.value), label), hasTargetHistory: way !== null };
  const take = fitAnswer(live, question, answer);
  if (!take.ok) return take;
  const { merged, takenIn } = decide({ ...sides, way, pushed, take: take.value });
  step('merged');
  const judged = judgeFiles(live, merged, contents.value);
  if (!judged.ok) return judged;
  if (judged.value.wrong) return { ...err(`the live plan together with ${live.base} does not pass check, so nothing was changed: ${judged.value.wrong}`), data: { code: 'merged-invalid' } };
  step('checked');
  const beforeCommit = requireDetached(live);
  if (!beforeCommit.ok) return beforeCommit;

  const summary = summarize(sides.base, merged, contents.value);
  const tipFiles = remote?.tip && remote.open ? filesAt(live, remote.tip).value : null;
  // An open pull request that still shows edits which are gone by now needs a commit without them.
  const isStale = Boolean(tipFiles) && !isAncestor(live, remote.tip, target) && differing(tipFiles, merged).length > 0;
  let commit = null;
  let isNew = false;
  let isOnTip = false;
  if (differing(sides.base, merged).length > 0 || isStale) {
    const newest = batches.at(-1);
    const isSame = newest && differing(filesAt(live, newest.sha).value ?? new Map(), merged).length === 0 && git(live.worktree, 'rev-parse', `${newest.sha}^1`).value === target && (!remote?.tip || isAncestor(live, remote.tip, newest.sha));
    if (isSame) commit = newest.sha;
    else {
      const { value: { lines } } = readHistory(ctx.dir);
      // The end of the batch branch becomes a second parent, so that a normal push is enough.
      const second = remote?.tip && !isAncestor(live, remote.tip, target) ? [remote.tip] : [];
      const made = commitFiles(live, { base: target, baseFiles: sides.base, files: merged, parents: [target, ...second], message: messageOf(summary, lines) });
      if (!made.ok) return made;
      commit = made.value;
      isNew = true;
      isOnTip = second.length > 0;
    }
  }
  step('committed');
  const beforeWrite = requireDetached(live);
  if (!beforeWrite.ok) return beforeWrite;

  const changes = takenIn.map((name) => ({ file: path.join(ctx.dir, name), content: merged.has(name) ? contents.value.get(merged.get(name)) : null }));
  // policy.json goes alone: the repair of an interrupted change knows only plan.json and the nodes.
  const isPolicy = (c) => c.file.endsWith('policy.json');
  for (const part of [changes.filter(isPolicy), changes.filter((c) => !isPolicy(c))]) {
    const written = part.length ? commitChanges(part, ctx.io, ctx.dir) : ok(0);
    if (!written.ok) return written;
  }
  if (takenIn.length) noteTakenIn(ctx, takenIn, sides.live, merged, contents.value);
  step('written');
  // The ref of the batch is there before its push, so nothing of ours can arrive unknown. A new batch replaces the ones before
  // it; without a push they stay, because nobody knows what became of them. When HEAD moves, the ones before are settled. The
  // end of our branch always keeps a ref, or is under the new batch: it is how the next publish knows that branch as its own.
  const isMoved = target !== head.value;
  const others = batches.filter((b) => b.sha !== commit);
  const fresh = others.filter((b) => !b.isSettled);
  const end = remote?.tip && remote.tip !== commit && (isMoved || !isOnTip) ? remote.tip : null;
  const isGone = (b) => (isMoved ? !b.isSettled || (fresh.length > 0 && b.sha !== end) : isNew && Boolean(remote) && !b.isSettled && b.sha !== end);
  const n = Math.max(Date.now(), (batches.at(-1)?.n ?? 0) + 1);
  const moves = [
    'start', 'option no-deref', !isMoved ? `verify HEAD ${head.value}` : `update HEAD ${target} ${head.value}`,
    ...others.filter(isGone).map((b) => `delete ${b.ref} ${b.sha}`),
    ...(isMoved ? fresh : []).map((b) => `create ${settledOf(live)}${b.n} ${b.sha}`),
    ...(end && !others.some((b) => b.sha === end) ? [`create ${settledOf(live)}${n} ${end}`] : []),
    ...(isNew ? [`create ${batchesOf(live)}${n + 1} ${commit}`] : []), 'prepare', 'commit', '',
  ];
  const beforeRef = requireDetached(live);
  if (!beforeRef.ok) return beforeRef;
  const moved = gitWith(live.worktree, { input: moves.join('\n') }, 'update-ref', '--stdin');
  if (!moved.ok) return moved;
  step('moved');
  if (target !== head.value) followBase(ctx, head.value, target);
  return ok({ commit, target, summary, takenIn: takenIn.map(label).sort(idCompare), strangers });
}

/** The history line for files that came from the target branch. */
function noteTakenIn(ctx, names, before, after, contents) {
  const revision = (side, name) => (side.has(name) ? nodeRevision(contents.get(side.get(name))) : null);
  const nodes = names.filter((n) => n.startsWith('nodes/')).map((n) => ({ id: labelOf(n, contents.get(after.get(n)), contents.get(before.get(n))), fields: ['taken in'], before: revision(before, n), after: revision(after, n) }));
  const plan = names.includes('plan.json') ? { plan: ['taken in'], planAfter: revision(after, 'plan.json') } : {};
  const added = appendHistory(ctx.dir, { v: 1, at: ctx.now.toISOString(), ...ctx.who, command: 'publish', nodes, ...plan });
  if (!added.ok) ctx.onRepair(`the history could not be written: ${added.error}`);
}

/** Bring the index and the other files of the folder to the new HEAD. Only for show, so a failure here stops nothing. */
function followBase(ctx, from, to) {
  const { live } = ctx;
  const { top, inside } = homeOf(live);
  const [a, b] = [filesAt(live, from, true), filesAt(live, to, true)];
  const plain = a.ok && b.ok ? differing(a.value, b.value).filter((n) => !/^(plan|policy)\.json$|^nodes\//.test(n)) : [];
  const untouched = plain.filter((n) => !a.value.has(n) || git(top, 'hash-object', '--', `${inside}/${n}`).value === a.value.get(n));
  if (!requireDetached(live).ok) {
    ctx.onRepair('HEAD is attached or unreadable; skipped resetting the index and following the target branch');
    return;
  }
  const reset = git(top, 'reset', '--quiet');
  const present = untouched.filter((n) => b.value.has(n));
  const out = present.length ? git(top, 'checkout', '--quiet', 'HEAD', '--', ...present.map((n) => `:(top,literal)${inside}/${n}`)) : ok('');
  if (!reset.ok || !out.ok) ctx.onRepair('git status in the live folder may show more than it should until the next publish');
}

function withDetachedPlanLock(ctx, fn) {
  return withLock(ctx.dir, fn, {
    ...ctx,
    revalidatePlace() {
      const current = ctx.revalidatePlace?.();
      if (current && !current.ok) return current;
      return requireDetached(ctx.live);
    },
  });
}

function runPublish(ctx, f) {
  const answer = readAnswer(f);
  if (!answer.ok) return answer;
  if (answer.value && f['no-push']) return usageErr('--no-push does not look at the target branch, so it asks nothing and takes no answer');
  return holdPublishLock(ctx, () => {
    const step = ctx.onStep ?? (() => {});
    step('publish locked');
    const current = ctx.revalidatePlace?.();
    if (current && !current.ok) return current;
    const detached = requireDetached(ctx.live);
    if (!detached.ok) return detached;
    if (dropDamagedBatches(ctx.live)) ctx.onRepair('the record of a batch was damaged and is gone now, so publish may ask about changes that were our own');
    const remote = f['no-push'] ? ok(null) : lookAtRemote(ctx, f);
    if (!remote.ok) return remote;
    step('fetched');
    const done = withDetachedPlanLock(ctx, () => prepare(ctx, answer.value, remote.value));
    if (!done.ok) return done;
    const { commit, target, summary, takenIn, strangers } = done.value;
    step('plan released');
    const data = { commit, base: target, nodes: { changed: summary.changed, added: summary.added, removed: summary.removed }, files: summary.files, takenIn, strangers, pushed: false, pullRequest: remote.value?.open?.url ?? null };
    const inText = takenIn.length ? `took in from ${ctx.live.base}: ${takenIn.join(', ')}` : '';
    const strangeText = strangers.length ? `not edited with this tool, look at them: ${strangers.map((s) => clean(s.id)).join(', ')}` : '';
    const say = (...lines) => [...lines, inText, strangeText].filter(Boolean).join('\n');
    if (!commit) return ok({ text: say('nothing to publish'), data });
    const what = `${count(total(summary), 'node')} in ${commit.slice(0, 12)}`;
    if (!remote.value) return ok({ text: say(`committed ${what}, not pushed`), data });

    const { gh, repo, branch, tip } = remote.value;
    const later = 'The live plan is unharmed and the commit is kept; run publish again';
    const beforePush = requireDetached(ctx.live);
    if (!beforePush.ok) return { ...beforePush, data: { ...data, ...beforePush.data } };
    if (tip !== commit) {
      const pushed = pushBatch(ctx, f, remote.value, commit);
      if (!pushed.ok) {
        if (pushed.data?.code === 'publish-attached') return { ...pushed, data: { ...data, ...pushed.data } };
        return { ...err(`the batch could not be pushed to ${branch}: ${pushed.error}. ${later}`), data: { ...data, code: 'push-failed' } };
      }
    }
    data.pushed = true;
    step('pushed');
    const open = openPull(gh, repo, branch);
    const beforePull = requireDetached(ctx.live, { pushed: data.pushed });
    if (!beforePull.ok) return { ...beforePull, data: { ...data, ...beforePull.data } };
    const { title, body } = pullText(summary);
    const text = !open.ok ? open : open.value
      ? gh('pr', 'edit', String(open.value.number), '--repo', repo, '--title', title, '--body', body)
      : gh('pr', 'create', '--repo', repo, '--base', ctx.live.base, '--head', branch, '--title', title, '--body', body);
    if (!text.ok) return { ...err(`the batch is pushed to ${branch}, but its pull request could not be written: ${clean(text.error)}. ${later}`), data: { ...data, code: 'pull-request-failed' } };
    data.pullRequest = open.value?.url ?? /https:\/\/\S+/.exec(text.value)?.[0] ?? null;
    step('pull request');
    return ok({ text: say(`published ${what}: ${data.pullRequest ?? branch}`), data });
  });
}

/** Set one node back to what the target branch had at the last publish. */
function discard(ctx, f) {
  const [id, note] = [last(f, 'discard').trim(), last(f, 'note')?.trim()];
  if (!note) return usageErr('publish --discard <ID> needs --note <why>');
  return holdPublishLock(ctx, () => withDetachedPlanLock(ctx, () => {
    const detached = requireDetached(ctx.live);
    if (!detached.ok) return detached;
    sweepTemps(ctx.dir);
    const [old, now] = [filesAt(ctx.live, 'HEAD'), filesOnDisk(ctx.live)];
    const failed = [old, now].find((r) => !r.ok);
    if (failed) return failed;
    const name = `nodes/${slug(id)}.json`;
    const found = contentsOf(ctx.live, [old, now].map((side) => side.value.get(name)).filter(Boolean));
    if (!found.ok) return found;
    if (![...found.value.values()].some((b) => attempt(() => JSON.parse(b.toString('utf8')).id).value === id)) return err(`no node ${clean(id, 60)}, neither here nor on ${ctx.live.base}; an ID must be written exactly`);
    if (old.value.get(name) === now.value.get(name)) return ok({ text: `${id} is as on ${ctx.live.base} already`, data: { id, changed: false } });
    const files = new Map(now.value);
    if (old.value.has(name)) files.set(name, old.value.get(name)); else files.delete(name);
    const contents = contentsOf(ctx.live, [...files.values(), ...now.value.values()]);
    if (!contents.ok) return contents;
    const judged = judgeFiles(ctx.live, files, contents.value);
    if (!judged.ok) return judged;
    if (judged.value.wrong) return err(`without the edits of ${id} the plan does not pass check, so nothing was changed: ${judged.value.wrong}`);
    const bytes = (side) => contents.value.get(side.get(name));
    const saved = commitChanges([{ file: nodeFile(ctx.dir, id), content: files.has(name) ? bytes(files) : null }], ctx.io, ctx.dir);
    if (!saved.ok) return saved;
    const revision = (b) => (b ? nodeRevision(b) : null);
    const line = { v: 1, at: ctx.now.toISOString(), ...ctx.who, command: 'publish --discard', note: clean(note, 300), nodes: [{ id: labelOf(name, bytes(files), bytes(now.value)), fields: ['discarded'], before: revision(bytes(now.value)), after: revision(bytes(files)) }] };
    const added = appendHistory(ctx.dir, line);
    if (!added.ok) ctx.onRepair(`the history could not be written: ${added.error}`);
    return ok({ text: `${id} is as on ${ctx.live.base} again; the next publish shows it`, data: { id, changed: true } });
  }));
}

export function publishCommand(ctx, pos, f) {
  if (!ctx.live) return err('only a live plan is published; give --plan @<name>');
  const detached = requireDetached(ctx.live);
  if (!detached.ok) return detached;
  if (pos.length > 1) return usageErr('publish takes no arguments; it always publishes the whole live plan');
  if (f.discard) return f.discard.length > 1 || f.take || f.digest || f['no-push'] ? usageErr('--discard takes one node and stands alone') : discard(ctx, f);
  return runPublish(ctx, f);
}

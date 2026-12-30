// The files of a live plan as Git sees them: at a commit, on disk, and as a new commit. Contents are compared by blob ID, as
// `git add` would compute it, so a checkout with other line endings makes no difference. Only plan files are ever looked at.
import fs from 'node:fs';
import path from 'node:path';
import { checkPlan } from './check.mjs';
import { git, gitWith, repositoryAround } from './git.mjs';
import { readHistory } from './history.mjs';
import { attempt, err, idCompare, ok } from './result.mjs';
import { nodeRevision } from './revision.mjs';
import { ID_RE } from './schema.mjs';
import { readPlanDir, slug } from './store.mjs';

export const isPlanFile = (name) => name === 'plan.json' || name === 'policy.json' || /^nodes\/[^/]+\.json$/.test(name);
/** The worktree of a live plan and the plan folder inside it, with `/`. */
export const homeOf = (live) => ({ top: live.worktree, inside: path.posix.relative(live.worktree, live.plan) });

/** The files below the plan folder at a commit: Map<name, blob ID>. `isAll` includes files that are no plan files. */
export function filesAt(live, commit, isAll = false) {
  const { top, inside } = homeOf(live);
  const listed = git(top, 'ls-tree', '-r', '-z', '--full-tree', commit, '--', `${inside}/`);
  if (!listed.ok) return listed;
  const rows = listed.value.split('\0').filter(Boolean).map((l) => /^\d+ blob ([0-9a-f]+)\t(.+)$/s.exec(l)).filter(Boolean);
  return ok(new Map(rows.map(([, id, name]) => [name.slice(inside.length + 1), id]).filter(([name]) => isAll || isPlanFile(name))));
}

export const batchesOf = (live) => `refs/plan/batches/${live.name}/`;
/** Batches from before the last publish that moved HEAD. Their contents have had their time, but the end of our branch may be one of them. */
export const settledOf = (live) => `refs/plan/batches-settled/${live.name}/`;
/**
 * What the repository knows by itself: { batches: [{ n, ref, sha, isSettled }], base }. batches are those with a ref, oldest
 * first; base is the commit of the target branch, or null.
 */
export function refsNow(live) {
  const bases = [`refs/remotes/origin/${live.base}`, `refs/heads/${live.base}`];
  const listed = git(live.worktree, 'for-each-ref', '--format=%(refname) %(objectname)', batchesOf(live), settledOf(live), ...bases);
  if (!listed.ok) return listed;
  const refs = new Map(listed.value.split(/\r?\n/).filter(Boolean).map((l) => l.split(' ')));
  const batches = [batchesOf(live), settledOf(live)].flatMap((at) => [...refs].filter(([ref]) => ref.startsWith(at)).map(([ref, sha]) => ({ n: Number(ref.slice(at.length)), ref, sha, isSettled: at === settledOf(live) }))).sort((a, b) => a.n - b.n);
  return ok({ batches, base: bases.map((ref) => refs.get(ref)).find(Boolean) ?? null });
}

/**
 * Remove refs of batches that lead to nothing, as after a power cut: with one of them Git cannot even fetch. Returns how many.
 */
export function dropDamagedBatches(live) {
  const folders = [batchesOf(live), settledOf(live)].map((at) => path.join(repositoryAround(live.worktree)?.commonDir ?? '', at));
  const files = folders.flatMap((folder) => (attempt(() => fs.readdirSync(folder)).value ?? []).filter((n) => /^\d+$/.test(n)).map((n) => path.join(folder, n)));
  const empty = files.filter((file) => { const text = attempt(() => fs.readFileSync(file, 'utf8')); return text.ok && !/^[0-9a-f]{40,64}\s*$/.test(text.value); });
  for (const file of empty) attempt(() => fs.rmSync(file));
  const { batches } = refsNow(live).value ?? { batches: [] };
  const found = batches.length ? gitWith(live.worktree, { input: batches.map((b) => `${b.sha}\n`).join('') }, 'cat-file', '--batch-check') : ok('');
  const lost = found.ok ? batches.filter((b) => found.value.includes(`${b.sha} missing`)) : [];
  for (const { ref } of lost) git(live.worktree, 'update-ref', '-d', ref);
  return empty.length + lost.length;
}

/**
 * The commits of our batches, oldest first: those with a ref, and the earlier ones in the same pull request. A batch has the
 * target branch as its first parent and the batch before it as its second. onBase: made since the last publish that moved HEAD. A forced
 * push can bring HEAD back to a commit, so an older batch does not count again because it stands on that.
 * What cannot be read is left out: then `publish` asks more, and never less. Returns [{ sha, onBase }].
 */
export function ownCommits(live, batches) {
  const head = git(live.worktree, 'rev-parse', 'HEAD').value;
  const read = batches.length ? gitWith(live.worktree, { input: `${batches.map((b) => b.sha).join('\n')}\n^HEAD\n` }, 'rev-list', '--parents', '--stdin') : ok('');
  const parents = new Map((read.value ?? '').split(/\r?\n/).map((l) => l.split(' ')).map(([sha, ...of]) => [sha, of]));
  const own = [];
  for (const { sha, isSettled } of batches) {
    const chain = [];
    let onBase = !isSettled;
    for (let at = sha; at && !own.some((c) => c.sha === at); at = parents.get(at)?.[1]) {
      onBase &&= parents.get(at)?.[0] === head;
      chain.unshift({ sha: at, onBase });
    }
    own.push(...chain);
  }
  return own;
}

/** Run git log over commits, each against its first parent: Map<plan file, [blob ID after each change, or undefined for a deletion]>, as a Result. */
function contentsAlong(live, input, ...args) {
  const { top, inside } = homeOf(live);
  const log = gitWith(top, { input }, 'log', '--first-parent', '--diff-merges=first-parent', '--format=', '--raw', '--no-abbrev', '--no-renames', '-z', ...args, '--', `:(top,literal)${inside}`);
  if (!log.ok) return log;
  const out = new Map();
  for (const [, id, file] of log.value.matchAll(/:\d+ \d+ [0-9a-f]+ ([0-9a-f]+) [A-Z]\d*\0([^\0]+)/g)) {
    const name = file.slice(inside.length + 1);
    if (isPlanFile(name)) out.set(name, [...(out.get(name) ?? []), /^0+$/.test(id) ? undefined : id]);
  }
  return ok(out);
}

/** What the target branch went through between two commits along the first parents. A null result means that Git found no ancestry path. */
export function wayOf(live, from, to) {
  if (from === to) return ok(new Map());
  const ancestry = git(live.worktree, 'merge-base', '--is-ancestor', from, to);
  if (ancestry.ok) return contentsAlong(live, '', '--reverse', `${from}..${to}`);
  return ancestry.status === 1 ? ok(null) : ancestry;
}

/** What commits brought, in their order; nothing if that cannot be read. */
export const broughtBy = (live, shas) => (shas.length ? contentsAlong(live, `${shas.join('\n')}\n`, '--no-walk=unsorted', '--stdin').value : null) ?? new Map();

/** Is commit a the same as b, or under it? */
export const isAncestor = (live, a, b) => git(live.worktree, 'merge-base', '--is-ancestor', a, b).ok;

/** The plan files on disk: Map<name, blob ID>. Their contents are in the object store afterwards. */
export function filesOnDisk(live) {
  const { top, inside } = homeOf(live);
  const names = attempt(() => [
    ...['plan.json', 'policy.json'].filter((n) => fs.existsSync(path.join(live.plan, n))),
    ...fs.readdirSync(path.join(live.plan, 'nodes')).map((n) => `nodes/${n}`),
  ].filter(isPlanFile));
  if (!names.ok) return names;
  const ids = gitWith(top, { input: names.value.map((n) => `${inside}/${n}\n`).join('') }, 'hash-object', '-w', '--stdin-paths');
  if (!ids.ok) return ids;
  const list = ids.value.split(/\r?\n/).filter(Boolean);
  return list.length === names.value.length ? ok(new Map(names.value.map((n, i) => [n, list[i]]))) : err('git did not answer for every plan file');
}

/** The contents of blobs: Map<ID, Buffer>. */
export function contentsOf(live, ids) {
  const wanted = [...new Set(ids)];
  if (wanted.length === 0) return ok(new Map());
  const read = gitWith(live.worktree, { input: wanted.map((id) => `${id}\n`).join(''), isBytes: true }, 'cat-file', '--batch');
  if (!read.ok) return read;
  return attempt(() => {
    const out = new Map();
    for (let at = 0; at < read.value.length;) {
      const end = read.value.indexOf(10, at);
      const [id, type, size] = read.value.toString('latin1', at, end).split(' ');
      if (type !== 'blob') throw new Error(`git has no content for ${id}`);
      out.set(id, read.value.subarray(end + 1, end + 1 + Number(size)));
      at = end + 1 + Number(size) + 1;
    }
    return out;
  });
}

/** Reads a content ID as an object of its fields, null for undefined. A file that is no JSON object counts as one field. */
export function fieldReader(contents) {
  const known = new Map();
  return (id) => {
    if (id === undefined) return null;
    if (!known.has(id)) {
      const { value } = attempt(() => JSON.parse(contents.get(id).toString('utf8')));
      known.set(id, value && typeof value === 'object' && !Array.isArray(value) ? value : { id });
    }
    return known.get(id);
  };
}

/** Read a plan from files that need not be on disk, and run `check` on it: { plan, nodes, problems, wrong: first error or null }. */
export function judgeFiles(live, files, contents) {
  const read = readPlanDir(live.plan, { source: {
    hasPlan: () => files.has('plan.json'), plan: () => contents.get(files.get('plan.json')),
    nodeNames: () => [...files.keys()].filter((n) => n.startsWith('nodes/')).map((n) => n.slice(6)), node: (f) => contents.get(files.get(`nodes/${f}`)),
  } });
  if (!read.ok) return ok({ wrong: read.error });
  return ok({ ...read.value, wrong: checkPlan(read.value).find((x) => x.level === 'error')?.message ?? null });
}

/** What a plan file is called for people: the ID of its node, or its name if that ID belongs to another file. Nothing that is no ID gets into the answer. */
export function labelOf(name, ...contents) {
  if (!name.startsWith('nodes/')) return name;
  const id = contents.filter(Boolean).map((bytes) => attempt(() => JSON.parse(bytes.toString('utf8')).id)).find((r) => r.ok && typeof r.value === 'string' && ID_RE.test(r.value) && name === `nodes/${slug(r.value)}.json`);
  return id?.value ?? name.slice(6, -5).replace(/[^A-Za-z0-9._-]/g, '?').slice(0, 60);
}

/** Make a commit on top of `base` in which the plan files are exactly `files`. Uses an index of its own; nothing else moves. */
export function commitFiles(live, { base, baseFiles, files, parents, message }) {
  const { top, inside } = homeOf(live);
  const around = repositoryAround(top);
  if (!around) return err(`${top} is not in a Git repository`);
  const indexFile = path.join(around.gitDir, `plan-publish.${process.pid}.index`);
  const run = (input, ...args) => gitWith(top, { indexFile, input }, ...args);
  try {
    const read = run('', 'read-tree', base);
    if (!read.ok) return read;
    const lines = [...new Set([...baseFiles.keys(), ...files.keys()])].filter((n) => baseFiles.get(n) !== files.get(n))
      .map((n) => (files.has(n) ? `100644 ${files.get(n)}\t${inside}/${n}\0` : `0 ${'0'.repeat(base.length)}\t${inside}/${n}\0`));
    const updated = lines.length ? run(lines.join(''), 'update-index', '-z', '--index-info') : ok('');
    if (!updated.ok) return updated;
    const tree = run('', 'write-tree');
    if (!tree.ok) return tree;
    const made = gitWith(top, { input: message }, 'commit-tree', tree.value.trim(), ...parents.flatMap((p) => ['-p', p]), '-F', '-');
    return made.ok ? ok(made.value.trim()) : made;
  } finally {
    attempt(() => fs.rmSync(indexFile, { force: true }));
    attempt(() => fs.rmSync(`${indexFile}.lock`, { force: true }));
  }
}

/**
 * Edits that went past this tool. Compare every file with its last history line, or with the target branch if it has none: [{ id, why }].
 */
export function strangersIn(ctx, head, now) {
  const { value: { lines } } = readHistory(ctx.dir);
  const recorded = new Map(lines.flatMap((l) => l.nodes.filter((n) => !n.fields.includes('announcedPr')).map((n) => [`nodes/${slug(n.id)}.json`, { id: n.id, after: n.after }])));
  const plan = lines.findLast((l) => l.plan);
  if (plan) recorded.set('plan.json', { id: 'plan.json', after: plan.planAfter });
  const bytes = (name) => attempt(() => fs.readFileSync(path.join(ctx.dir, name))).value;
  const found = [];
  for (const name of new Set([...now.keys(), ...head.keys(), ...recorded.keys()])) {
    if (name === 'policy.json') continue; // kept by hand
    const last = recorded.get(name);
    const present = now.has(name) ? nodeRevision(bytes(name) ?? '') : null;
    if (last ? last.after === present : now.get(name) === head.get(name)) continue;
    const why = present === null ? 'its file is gone' : last ? 'its file differs from the last recorded edit' : 'it was changed without a recorded edit';
    found.push({ id: last?.id ?? labelOf(name, bytes(name)), why });
  }
  return found.sort((a, b) => idCompare(a.id, b.id));
}

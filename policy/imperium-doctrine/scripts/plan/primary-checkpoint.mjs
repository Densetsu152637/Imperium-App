// Track the exact primary roadmap paths owned by a coherent batch of serialized plan-tool edits.
import fs from 'node:fs';
import { randomUUID } from 'node:crypto';
import { attempt, err, ok } from './result.mjs';
import { blobId, checkPrimary, cleanGraph, indexGraph, mainContains, primaryGraph, sameEntries, treeGraph } from './primary-git.mjs';

const oid = (value) => typeof value === 'string' && /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/.test(value);

/** A refusal that the coordinator can settle by adopting the current files. The message names that command. */
const adoptable = (why) => ({
  ...err(why + '. Check the current roadmap files, then keep them with plan repair --as root --keep-current --note <why>'), isAdoptable: true,
});

/** The recorded batch, or null when there is none. */
export function readCheckpoint(site) {
  const read = attempt(() => {
    const stat = fs.lstatSync(site.marker, { throwIfNoEntry: false });
    return !stat ? null : stat.isFile() ? JSON.parse(fs.readFileSync(site.marker, 'utf8')) : false;
  });
  if (!read.ok || read.value === null) return read;
  const item = read.value;
  const valid = (file) => typeof file?.name === 'string' && site.isGraphFile(file.name) && (file.before === null || oid(file.before)) &&
    ((file.after === null && file.disk === null) || (oid(file.after) && oid(file.disk)));
  const isOwned = (name) => item.files.some((file) => file.name === name);
  return item?.format === 2 && oid(item.parent) && Array.isArray(item.files) && item.files.every(valid) &&
    new Set(item.files.map(({ name }) => name)).size === item.files.length &&
    (item.replaced === undefined || (Array.isArray(item.replaced) && item.replaced.every(isOwned))) ? read : err('the primary roadmap checkpoint is malformed. Inspect ' + site.marker + ' and move it out of the .git folder before retrying');
}

export function updateGraph(base, updates) {
  const next = new Map(base);
  for (const { name, after } of updates) {
    if (after === null) next.delete(name);
    else next.set(name, after);
  }
  return next;
}

export function ownedFiles(base, goal) {
  return [...new Set([...base.keys(), ...goal.keys()])].sort().filter((name) => base.get(name) !== goal.get(name))
    .map((name) => ({ name, before: base.get(name) ?? null, after: goal.get(name) ?? null }));
}

/** The paths of a recorded batch that still wait and would replace a newer version on main. */
function waitingReplaced(checkpoint, base) {
  const after = new Map(checkpoint?.files.map((file) => [file.name, file.after]));
  return (checkpoint?.replaced ?? []).filter((name) => (base.get(name) ?? null) !== after.get(name));
}

/** The same paths for the current record and the changes now to be recorded, together with newly found ones. */
export function replacedPaths(checkpoint, base, goal, found = []) {
  return [...new Set([...waitingReplaced(checkpoint, base), ...found])].filter((name) => base.get(name) !== goal.get(name)).sort();
}

/** The paths to warn about, read from the record alone, for a graph that cannot be verified yet. */
export function recordedReplaced(site) {
  const saved = readCheckpoint(site);
  if (!saved.ok) return saved;
  const base = treeGraph(site, site.parent);
  return base.ok ? ok(waitingReplaced(saved.value, base.value)) : base;
}

export const replacedWarnings = (names) =>
  names.map((name) => 'local main has a newer ' + name + '; compare the two before you commit the batch');

/**
 * Where the recorded batch stands on the current main: { state, files still waiting for a commit }. Only the owned paths count,
 * so other commits and merges may move main. A batch that is partly committed or overwritten needs the coordinator.
 */
function settleBatch(site, checkpoint, base) {
  if (!checkpoint) return ok({ state: 'none', files: [] });
  const { parent, files } = checkpoint;
  if (parent === site.parent) return ok({ state: 'current', files });
  const contained = mainContains(site, parent);
  if (!contained.ok) return contained;
  if (!contained.value) return adoptable('local main no longer contains ' + parent + ', the commit the roadmap batch was recorded on');
  const matches = (side) => files.every((file) => (base.get(file.name) ?? null) === file[side]);
  if (matches('after')) return ok({ state: 'committed', files: [] });
  if (matches('before')) return ok({ state: 'moved', files });
  const differing = files.find((file) => (base.get(file.name) ?? null) !== file.after);
  return adoptable('local main moved and its ' + differing.name + ' differs from the recorded roadmap batch');
}

/** The committed graph and the current files, refused while Git is busy or roadmap paths are staged. */
export function observePrimary(site, { allowTransaction = false } = {}) {
  const ready = checkPrimary(site, site.parent, { allowTransaction });
  if (!ready.ok) return ready;
  const base = treeGraph(site, site.parent);
  if (!base.ok) return base;
  const index = indexGraph(site);
  if (!index.ok) return index;
  if (!sameEntries(base.value, index.value)) return err('the primary roadmap has staged changes; retain or resolve them before editing');
  const graph = primaryGraph(site);
  return graph.ok ? ok({ base: base.value, disk: graph.value }) : graph;
}

/**
 * Verify the batch, current graph and scoped index. Only repair may exclude explicitly recorded interrupted paths.
 * `state` is none, current, moved (still waiting, on a newer main) or committed.
 */
export function inspectPrimaryBatch(site, { interrupted = null } = {}) {
  const seen = observePrimary(site, { allowTransaction: interrupted !== null });
  if (!seen.ok) return seen;
  const saved = readCheckpoint(site);
  if (!saved.ok) return saved;
  const { base, disk } = seen.value;
  const settled = settleBatch(site, saved.value, base);
  if (!settled.ok) return settled;
  const { state, files } = settled.value;
  const expected = updateGraph(base, files);
  const literal = files.filter(({ name }) => !interrupted?.has(name));
  const changed = literal.find((file) => {
    const bytes = disk.get(file.name);
    return (bytes === undefined ? null : blobId(bytes, site.parent)) !== file.disk;
  });
  if (changed) return adoptable('the current roadmap bytes differ from the verified checkpoint at ' + changed.name);
  const guarded = new Set([...literal.map(({ name }) => name), ...(interrupted ?? [])]);
  const unguarded = (graph) => new Map([...graph].filter(([name]) => !guarded.has(name)));
  const clean = cleanGraph(site, unguarded(disk), unguarded(expected));
  if (!clean.ok) return clean;
  return clean.value ? ok({ base, expected, disk, state, replaced: replacedPaths(saved.value, base, expected) }) : adoptable('the primary roadmap has edits outside the verified batch');
}

/**
 * Record only verified batch paths. The marker is local Git metadata and never enters the working index. Paths that would replace
 * a newer version on main stay marked until they are committed; `found` adds new ones.
 */
export function storePrimaryBatch(site, base, goal, disk, found = []) {
  const recorded = readCheckpoint(site);
  if (!recorded.ok) return recorded;
  const replaced = replacedPaths(recorded.value, base, goal, found);
  const files = ownedFiles(base, goal).map((file) => ({
    ...file, disk: file.after === null ? null : blobId(disk.get(file.name), site.parent),
  }));
  return attempt(() => {
    if (!files.length) {
      if (fs.existsSync(site.marker)) fs.unlinkSync(site.marker);
      return files;
    }
    const temp = site.marker + '.' + randomUUID() + '.tmp';
    fs.writeFileSync(temp, JSON.stringify({ format: 2, parent: site.parent, files, ...(replaced.length ? { replaced } : {}) }, null, 2) + '\n', { flag: 'wx', mode: 0o600 });
    fs.renameSync(temp, site.marker);
    return files;
  });
}

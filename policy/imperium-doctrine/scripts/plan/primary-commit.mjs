// Save only the exact graph file changes handed over by saveState. Git publication belongs to the coordinator.
import path from 'node:path';
import { err, ok } from './result.mjs';
import { canonicalBlobId, checkPrimary, indexGraph, primaryGraph, sameEntries, sameGraph } from './primary-git.mjs';
import { inspectPrimaryBatch, storePrimaryBatch, updateGraph } from './primary-checkpoint.mjs';
import { applyPrimaryFiles, finishPrimaryFiles, preparePrimaryFiles } from './primary-files.mjs';

function exactChanges(site, changes) {
  const scoped = changes.map(({ file, content }) => ({
    name: path.relative(site.top, file).split(path.sep).join('/'),
    bytes: content === null ? null : Buffer.from(content),
  }));
  if (new Set(scoped.map((change) => change.name)).size !== scoped.length || scoped.some(({ name }) => !site.isGraphFile(name))) {
    return err('the primary roadmap writer received a duplicate or out-of-scope file');
  }
  return ok(scoped);
}

const needsRepair = (message) => ({
  ...err('primary roadmap write needs inspection: ' + message + '. Run plan repair for the primary roadmap'),
  exit: 8,
  data: { code: 'primary-commit-pending' },
});

function verifyApplied(site, before, expectedDisk) {
  const quiet = checkPrimary(site, site.parent, { allowTransaction: true });
  if (!quiet.ok) return quiet;
  const index = indexGraph(site);
  if (!index.ok) return index;
  if (!sameEntries(index.value, before.base)) return err('the staged roadmap changed during the write');
  const graph = primaryGraph(site);
  if (!graph.ok) return graph;
  return sameGraph(expectedDisk, graph.value) ? ok(null) : err('roadmap files changed during the write');
}

function saveFiles(site, before, files, io) {
  const updates = [];
  for (const { name, bytes } of files) {
    const canonical = bytes === null ? ok(null) : canonicalBlobId(site, name, bytes);
    if (!canonical.ok) return canonical;
    updates.push({ name, after: canonical.value });
  }
  const pending = preparePrimaryFiles(site, files, before.disk);
  const prepared = pending.ok ? pending.value : pending;
  if (!prepared.ok) return needsRepair(prepared.error);
  const journal = prepared.value;
  const applied = applyPrimaryFiles(site, journal, io?.onStep);
  const written = applied.ok ? applied.value : applied;
  if (!written.ok) return needsRepair(written.error);
  const expectedDisk = updateGraph(before.disk, files.map(({ name, bytes }) => ({ name, after: bytes })));
  const verified = verifyApplied(site, before, expectedDisk);
  if (!verified.ok) return needsRepair(verified.error);
  const expected = updateGraph(before.expected, updates);
  const saved = storePrimaryBatch(site, before.base, expected, expectedDisk);
  if (!saved.ok) return needsRepair(saved.error);
  const finished = finishPrimaryFiles(site, journal);
  return finished.ok ? ok(files.length) : needsRepair(finished.error);
}

/** Save one locked primary edit and add its exact paths to the local checkpoint for the next coordinator commit. */
export function savePrimaryChanges(locked, changes, io) {
  if (!locked) return err('the primary roadmap cannot be written outside its writer lock');
  if (!locked.ok) return locked;
  const site = locked.value;
  const before = inspectPrimaryBatch(site);
  if (!before.ok) return before;
  if (!changes.length) return ok(0);
  const files = exactChanges(site, changes);
  if (!files.ok) return files;
  if (['moved', 'committed'].includes(before.value.state)) {
    const settled = storePrimaryBatch(site, before.value.base, before.value.expected, before.value.disk);
    if (!settled.ok) return settled;
  }
  return saveFiles(site, before.value, files.value, io);
}

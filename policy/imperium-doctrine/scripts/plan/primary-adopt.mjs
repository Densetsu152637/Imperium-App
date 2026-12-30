// Let the coordinator settle a roadmap batch that no longer fits local main, by keeping the files exactly as they are now.
import fs from 'node:fs';
import path from 'node:path';
import { checkPlan } from './check.mjs';
import { recordPrimaryRepair } from './primary-audit.mjs';
import { observePrimary, ownedFiles, readCheckpoint, replacedPaths, replacedWarnings, storePrimaryBatch } from './primary-checkpoint.mjs';
import { releasePrimaryFiles } from './primary-files.mjs';
import { canonicalGraph, sameGraph, treeGraph } from './primary-git.mjs';
import { err, ok } from './result.mjs';
import { readPlanDir } from './store.mjs';
import { forgetTransaction, hasTransaction } from './transaction.mjs';

/** The plan on disk, if it passes `check`. */
export function checkedGraph(site) {
  const graph = readPlanDir(site.dir);
  if (!graph.ok) return graph;
  const problem = checkPlan(graph.value).find(({ level }) => level === 'error');
  return problem ? err('the current primary roadmap does not pass check: ' + problem.message) : graph;
}

/** Forgetting an old-format transaction deletes its candidates, so the coordinator has to take them first. */
function oldCandidates(site, { journal, files }) {
  return journal ? [] : files.flatMap(({ candidate }) => candidate && fs.existsSync(path.join(site.dir, candidate)) ? [candidate] : []);
}

/** Batch paths that other commits changed on main since `parent`. Committing the kept files replaces those versions. */
function replacedOnMain(site, parent, base, files) {
  if (!parent || parent === site.parent) return [];
  const old = treeGraph(site, parent);
  return files.map(({ name }) => name).filter((name) => !old.ok || old.value.get(name) !== base.get(name));
}

function release(site, journal) {
  if (journal) return releasePrimaryFiles(site, journal);
  if (!hasTransaction(site.dir)) return ok([]);
  const closed = forgetTransaction(site.dir);
  return closed.ok ? ok([]) : closed;
}

/**
 * Record every difference between the current files and local main as the new batch. No graph file is written, and recovery
 * copies stay. History comes first: if it fails, the old batch or transaction still blocks edits and the command can be repeated.
 */
export function adoptPrimary(ctx, site, seen, note) {
  const recorded = readCheckpoint(site);
  if (!recorded.ok) return recorded;
  const candidates = oldCandidates(site, seen);
  if (candidates.length) return err('verify and move the recovery files out of the roadmap folder: ' + candidates.join(', '));
  const found = observePrimary(site, { allowTransaction: true });
  if (!found.ok) return found;
  const valid = checkedGraph(site);
  if (!valid.ok) return valid;
  const { base, disk } = found.value;
  const goal = canonicalGraph(site, disk);
  if (!goal.ok) return goal;
  const again = observePrimary(site, { allowTransaction: true });
  if (!again.ok) return again;
  if (!sameGraph(disk, again.value.disk)) return err('the current roadmap bytes changed while verifying the repair');
  const pending = ownedFiles(base, goal.value);
  const newer = replacedOnMain(site, seen.journal?.parent ?? recorded.value?.parent, base, pending);
  const replaced = replacedPaths(recorded.value, base, goal.value, newer);
  const names = [...seen.files, ...(recorded.value?.files ?? []), ...pending].map(({ name }) => name);
  const files = [...new Set(names)].sort().map((name) => ({ name, state: 'adopted' }));
  const audit = recordPrimaryRepair(ctx, site, { journal: seen.journal, files, replaced }, disk, note);
  if (!audit.ok) return err('could not record the repair in private history; nothing was released: ' + audit.error);
  const saved = storePrimaryBatch(site, base, goal.value, disk, replaced);
  if (!saved.ok) return saved;
  const released = release(site, seen.journal);
  if (!released.ok) return released;
  return ok({
    text: [
      'Kept the current roadmap files as they are and recorded them as the batch on ' + site.parent + '.',
      ...saved.value.map(({ name }) => name),
      ...replacedWarnings(replaced),
      ...released.value.map((file) => 'recovery copy kept at ' + file),
    ].join('\n'),
    data: { verdict: 'adopted', parent: site.parent, files: saved.value, copies: released.value, replaced },
  });
}

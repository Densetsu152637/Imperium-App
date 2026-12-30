// Primary roadmap file transaction. Displace originals into private recovery files, then install only at vacant paths.
import fs from 'node:fs';
import path from 'node:path';
import { attempt, err, ok } from './result.mjs';
import { blobId } from './primary-git.mjs';
import { TXN_FILE } from './transaction.mjs';

const FORMAT = 2;
const exists = (file) => fs.lstatSync(file, { throwIfNoEntry: false });
const scratchAt = (site, journal) => path.join(site.dir, journal.scratch);
const savedAt = (site, journal, i) => path.join(scratchAt(site, journal), String(i) + '.before');
const nextAt = (site, journal, i) => path.join(scratchAt(site, journal), String(i) + '.after');
const liveAt = (site, entry) => path.join(site.top, entry.name);

function oidAt(site, file) {
  const stat = exists(file);
  if (!stat) return null;
  return stat.isFile() ? blobId(fs.readFileSync(file), site.parent) : 'nonregular';
}

function validJournal(site, journal) {
  const oid = (value) => value === null || (typeof value === 'string' && /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/.test(value));
  return journal?.format === FORMAT && typeof journal.scratch === 'string' && /^\.plan-primary-[A-Za-z0-9]+$/.test(journal.scratch) &&
    oid(journal.parent) && journal.parent !== null && Array.isArray(journal.files) && journal.files.length > 0 &&
    journal.files.every((entry) => typeof entry?.name === 'string' && site.isGraphFile(entry.name) && oid(entry.before) && oid(entry.after)) &&
    new Set(journal.files.map((entry) => entry.name)).size === journal.files.length;
}

/** Read the pending transaction. Its `parent` may be behind the current main. Unsupported journals are left for inspection. */
export function readPrimaryJournal(site) {
  const seen = attempt(() => JSON.parse(fs.readFileSync(path.join(site.dir, TXN_FILE), 'utf8')));
  if (!seen.ok) return seen;
  if (seen.value?.format === 1) return ok(null);
  return validJournal(site, seen.value) ? seen : err('the primary transaction is malformed');
}

/** Announce the transaction before changing any graph pathname. All candidate bytes are already in the recovery folder. */
export function preparePrimaryFiles(site, files, before) {
  return attempt(() => {
    const scratch = fs.mkdtempSync(path.join(site.dir, '.plan-primary-'));
    const journal = {
      format: FORMAT, scratch: path.basename(scratch), parent: site.parent,
      files: files.map(({ name, bytes }) => ({
        name, before: before.has(name) ? blobId(before.get(name), site.parent) : null,
        after: bytes === null ? null : blobId(bytes, site.parent),
      })),
    };
    const recorded = attempt(() => {
      for (const [i, { bytes }] of files.entries()) {
        if (bytes !== null) fs.writeFileSync(nextAt(site, journal, i), bytes, { flag: 'wx' });
      }
      const pending = path.join(scratch, 'txn');
      fs.writeFileSync(pending, JSON.stringify(journal) + '\n', { flag: 'wx' });
      fs.linkSync(pending, path.join(site.dir, TXN_FILE));
    });
    if (!recorded.ok) return err(recorded.error + '. Recovery files are at ' + scratch);
    return ok(journal);
  });
}

function installFile(site, journal, entry, i) {
  const file = liveAt(site, entry);
  const saved = savedAt(site, journal, i);
  const parent = path.dirname(file);
  const directory = attempt(() => {
    if (!exists(parent) && entry.before === null) fs.mkdirSync(parent);
    return exists(parent)?.isDirectory() === true;
  });
  if (!directory.ok) return directory;
  if (!directory.value) return err('a primary roadmap directory changed during the write: ' + parent);
  if (entry.before !== null) {
    const moved = attempt(() => fs.renameSync(file, saved));
    if (!moved.ok) return moved;
    const previous = attempt(() => oidAt(site, saved));
    if (!previous.ok || previous.value !== entry.before) {
      // An intervening editor owns these bytes. Reattach them only if nobody has filled the pathname.
      attempt(() => fs.linkSync(saved, file));
      return err('the roadmap source changed before its write: ' + entry.name);
    }
  }
  return entry.after === null ? ok(null) : attempt(() => fs.linkSync(nextAt(site, journal, i), file));
}

/** A failure leaves originals and candidates under the recorded recovery folder. No rollback replaces a live file. */
export function applyPrimaryFiles(site, journal, onStep) {
  return attempt(() => {
    onStep?.('transaction');
    for (const [i, entry] of journal.files.entries()) {
      onStep?.('before-primary-file');
      const installed = installFile(site, journal, entry, i);
      if (!installed.ok) return installed;
      onStep?.('change');
    }
    return ok(null);
  });
}

/** Describe each recorded file without moving, deleting or installing anything. */
export function primaryFileStates(site, journal) {
  const read = attempt(() => {
    const stat = exists(scratchAt(site, journal));
    if (stat && !stat.isDirectory()) return err('the primary recovery folder is not a directory');
    return ok(journal.files.map((entry, i) => {
      const current = oidAt(site, liveAt(site, entry));
      const saved = oidAt(site, savedAt(site, journal, i));
      const prepared = oidAt(site, nextAt(site, journal, i));
      const state = current === entry.after ? 'after' : current === entry.before ? 'before' : current === null ? 'missing' : 'other';
      return {
        name: entry.name, state, current, saved, prepared,
        ...(saved === null ? {} : { original: savedAt(site, journal, i) }),
        ...(prepared === null ? {} : { candidate: nextAt(site, journal, i) }),
      };
    }));
  });
  return read.ok ? read.value : read;
}

/** Require operator custody for distinct recovery files before acknowledging the kept worktree. */
export function verifyPrimaryCopies(site, journal) {
  const states = primaryFileStates(site, journal);
  if (!states.ok) return states;
  const copies = states.value.flatMap(({ saved, prepared, current, original, candidate }, i) => [
    ...(saved !== null && saved !== current && saved !== journal.files[i].before ? [original] : []),
    ...(prepared !== null && prepared !== current && prepared !== journal.files[i].after ? [candidate] : []),
  ]);
  return copies.length ? err('verify and move the distinct recovery files out of scratch: ' + copies.join(', ')) : ok(null);
}

/** Remove only transaction-owned scratch paths after their captured bytes have been reconciled. */
export function finishPrimaryFiles(site, journal) {
  const safe = verifyPrimaryCopies(site, journal);
  if (!safe.ok) return safe;
  const removed = attempt(() => {
    const scratch = scratchAt(site, journal);
    const stat = exists(scratch);
    if (stat?.isDirectory()) {
      const files = journal.files.flatMap((_, i) => [savedAt(site, journal, i), nextAt(site, journal, i)]);
      for (const file of [...files, path.join(scratch, 'txn')]) if (exists(file)) fs.unlinkSync(file);
      fs.rmdirSync(scratch);
    }
    fs.unlinkSync(path.join(site.dir, TXN_FILE));
    return ok(null);
  });
  return removed.ok ? removed.value : removed;
}

/**
 * End the transaction after the coordinator adopted the current files. Copies that differ from those files stay where they are:
 * after an adoption they may be the only record of those bytes. Returns the kept paths.
 */
export function releasePrimaryFiles(site, journal) {
  const states = primaryFileStates(site, journal);
  if (!states.ok) return states;
  const kept = states.value.flatMap(({ current, saved, prepared, original, candidate }) => [
    ...(saved !== null && saved !== current ? [original] : []),
    ...(prepared !== null && prepared !== current ? [candidate] : []),
  ]);
  const closed = kept.length ? attempt(() => fs.unlinkSync(path.join(site.dir, TXN_FILE))) : finishPrimaryFiles(site, journal);
  return closed.ok ? ok(kept) : closed;
}

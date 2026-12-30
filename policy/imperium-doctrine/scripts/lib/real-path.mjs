// One spelling for a folder, so that paths can be compared: a short (8.3) Windows name, a junction and the long name of
// one folder are the same folder.
import fs from 'node:fs';
import path from 'node:path';

/** `p` with every link and short name resolved; where the end of it is missing, the part that exists is resolved. */
export function realPath(p) {
  const full = path.resolve(p);
  try {
    return fs.realpathSync.native(full);
  } catch {
    const parent = path.dirname(full);
    return parent === full ? full : path.join(realPath(parent), path.basename(full));
  }
}

/**
 * The same, but a path that is itself a junction or symbolic link stays that link: for choosing what to act on, where a
 * link must never stand for the folder it leads to.
 */
export function entryPath(p) {
  const full = path.resolve(p);
  let isLink = false;
  try { isLink = fs.lstatSync(full).isSymbolicLink(); } catch { /* missing: realPath resolves what exists */ }
  return isLink ? path.join(realPath(path.dirname(full)), path.basename(full)) : realPath(full);
}

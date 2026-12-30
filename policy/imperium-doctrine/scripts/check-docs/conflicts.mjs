// Repository rule: no tracked text file keeps the markers of an unresolved merge conflict.
import { CONFIG } from './config.mjs';

const MARKER = /^(?:<{7}|>{7}|\|{7}) /;

/** Binary files (they hold a NUL) are skipped; a bare `=======` counts only inside a conflict, Markdown also uses it. */
export function checkConflictMarkers(repo) {
  for (const f of repo.files) {
    if (CONFIG.conflictMarkerExempt.includes(f)) continue;
    const text = repo.read(f);
    if (text.includes('\0')) continue;
    let open = false;
    text.split('\n').forEach((line, i) => {
      if (!MARKER.test(line) && !(open && line === '=======')) return;
      if (line.startsWith('<<<<<<<')) open = true;
      if (line.startsWith('>>>>>>>')) open = false;
      repo.add('error', f, i + 1, 'merge conflict marker: resolve the conflict and remove the marker');
    });
  }
}

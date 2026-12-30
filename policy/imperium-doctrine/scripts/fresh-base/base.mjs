// Fresh-base worktrees.
// admit: fetch the remote base, cut the worktree from the fetched tip and record base_sha; offline, fall back to the
// remote-tracking base (else the local base) and record why. check: warn when base_sha is not an ancestor of HEAD; never deny, never rebase.
// Every function takes `run(cmd, args) -> { ok, status, out }` and never throws.

/** First non-empty line of a command's output, for a one-line reason. */
const firstLine = (text) => String(text ?? '').split(/\r?\n/).find((l) => l.trim())?.trim() ?? '';

/** The commit a ref names in `repo`, or null. */
function resolveCommit(run, repo, ref) {
  const r = run('git', ['-C', repo, 'rev-parse', '--verify', '--quiet', `${ref}^{commit}`]);
  return r.ok && r.out ? r.out : null;
}

/** A remote name git can take as a plain positional: no leading '-' (it would read as an option) and no path characters. */
const REMOTE_NAME = /^[A-Za-z0-9._][A-Za-z0-9._-]*$/;

/**
 * Choose the base to cut from. A successful fetch cuts from the freshly fetched `<remote>/<base>`. A skipped fetch
 * and a failed (offline) fetch both prefer the remote-tracking `<remote>/<base>` and only then the local `<base>`,
 * which may be behind it; a failed fetch records why. A dry run never fetches or writes refs: it decides from the
 * existing refs and records that the fetch was skipped. Returns { ok, record } or { ok: false, error }.
 */
export function chooseBase(run, { repo, base = 'main', remote = 'origin', fetch = true, dryRun = false }) {
  if (!REMOTE_NAME.test(remote)) return { ok: false, error: `remote name ${JSON.stringify(remote)} is not a valid remote name` };
  const remoteRef = `${remote}/${base}`;
  let reason = null;
  let candidates;
  if (dryRun || !fetch) {
    reason = dryRun ? 'fetch skipped (--dry-run)' : 'fetch skipped (--no-fetch)';
    candidates = [remoteRef, base];
  } else {
    // The explicit forced refspec writes the remote-tracking ref even when the clone's configured refspec does not
    // cover this branch (a single-branch clone); a plain `git fetch <remote> <base>` would update FETCH_HEAD alone.
    const f = run('git', ['-C', repo, 'fetch', '--quiet', remote, `+refs/heads/${base}:refs/remotes/${remoteRef}`]);
    if (f.ok) {
      candidates = [remoteRef];
    } else {
      reason = `fetch failed: ${firstLine(f.out) || `exit ${f.status}`}`;
      candidates = [remoteRef, base];
    }
  }
  for (const ref of candidates) {
    const sha = resolveCommit(run, repo, ref);
    if (sha) {
      return { ok: true, record: { base, base_ref: ref, base_sha: sha, fetched: fetch && !reason, fallback_reason: reason } };
    }
  }
  const tried = candidates.join(' or ');
  return { ok: false, error: reason ? `${reason}; and ${tried} does not resolve` : `${tried} does not resolve after the fetch` };
}

/**
 * Admission: choose the base, then `git worktree add -b <branch> <path> <base_sha>` (skipped with dryRun).
 * Returns { ok, record } where the record carries path, branch, base, base_ref, base_sha, fetched, fallback_reason
 * and created; or { ok: false, error, record? }.
 */
export function admit(run, { repo, branch, path, base, remote, fetch = true, dryRun = false }) {
  const chosen = chooseBase(run, { repo, base, remote, fetch, dryRun });
  if (!chosen.ok) return chosen;
  const record = { path, branch, ...chosen.record, created: false };
  if (dryRun) return { ok: true, record };
  const add = run('git', ['-C', repo, 'worktree', 'add', '-b', branch, path, record.base_sha]);
  if (!add.ok) return { ok: false, error: `worktree add failed: ${firstLine(add.out) || `exit ${add.status}`}`, record };
  return { ok: true, record: { ...record, created: true } };
}

/**
 * The preflight check of whoever works in the worktree. Returns { ok: true, warning: null } when base_sha is an ancestor of HEAD, else
 * { ok: true, warning } naming what to report. `ok` is false only for a usage problem; a stale base is a warning.
 * It runs only read-only git commands.
 */
export function check(run, { path, baseSha }) {
  if (!baseSha || !/^[0-9a-f]{4,64}$/i.test(baseSha)) return { ok: false, error: 'give --base-sha <commit sha>' };
  const head = resolveCommit(run, path, 'HEAD');
  if (!head) return { ok: false, error: `${path} has no HEAD commit (not a git checkout?)` };
  const known = resolveCommit(run, path, baseSha);
  if (!known) {
    return { ok: true, head, warning: `base_sha ${baseSha} is not in this repository; report it (the record may name another repository or an unfetched commit). Do not rebase.` };
  }
  const anc = run('git', ['-C', path, 'merge-base', '--is-ancestor', known, head]);
  if (anc.ok) return { ok: true, head, warning: null };
  if (anc.status === 1) {
    return { ok: true, head, warning: `base_sha ${baseSha} is not an ancestor of HEAD ${head.slice(0, 12)}: this branch was not cut from its recorded base, or its history was rewritten. Report it; do not rebase.` };
  }
  return { ok: true, head, warning: `could not compare base_sha ${baseSha} with HEAD: ${firstLine(anc.out) || `exit ${anc.status}`}. Report it; do not rebase.` };
}

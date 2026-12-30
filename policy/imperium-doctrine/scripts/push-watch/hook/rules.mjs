// The strict push rules as pure functions: they take what Git reported about one ref and say what enforcing would have
// decided. Nothing here refuses a push.

/** Branch names that are protected in every repository. Compared without case. */
const ALWAYS_PROTECTED = Object.freeze(['main', 'master', 'experimental']);
const BRANCH_PREFIX = 'refs/heads/';
const TAG_PREFIX = 'refs/tags/';

const isZeroId = (id) => /^0+$/.test(id);

/**
 * Read the lines Git writes to a pre-push hook: `<local ref> <local id> <remote ref> <remote id>`. The local ref is
 * free text that may hold spaces, so the line is read from its end. Lines that do not fit are left out.
 */
export function parseUpdates(text) {
  return text.split('\n').flatMap((line) => {
    const found = /^(.*) ([0-9a-f]{40,64}) (\S+) ([0-9a-f]{40,64})$/.exec(line);
    return found ? [{ newId: found[2], ref: found[3], oldId: found[4] }] : [];
  });
}

const isTag = (ref) => ref.startsWith(TAG_PREFIX);
export const branchName = (ref) => (ref.startsWith(BRANCH_PREFIX) ? ref.slice(BRANCH_PREFIX.length) : null);

/** The kind when it is plain from the update itself, else null: then the history has to be compared. */
export function plainKind({ ref, newId, oldId }) {
  if (isZeroId(newId)) return 'delete';
  if (isTag(ref)) return 'tag';
  if (isZeroId(oldId)) return 'create';
  return null;
}

const HISTORY_KINDS = Object.freeze({
  'fast-forward': { kind: 'fast-forward' },
  rewrite: { kind: 'rewrite', refusal: 'not-a-fast-forward' },
  // Git itself turns such an update down unless it is forced, so it counts as a rewrite.
  'old-commit-missing': { kind: 'rewrite', refusal: 'old-commit-missing' },
  unknown: { kind: 'unknown', refusal: 'history-not-compared' },
});

/** The branch this checkout follows was updated, and it may be the remote's default branch: nobody here knows. */
export const FOLLOWED_DEFAULT_UNKNOWN = 'followed-branch-default-unknown';
const PASSES = Object.freeze(['ordinary-branch', FOLLOWED_DEFAULT_UNKNOWN]);

/**
 * Judge one update.
 * @param {{ref: string, newId: string, oldId: string}} update
 * @param {keyof typeof HISTORY_KINDS} history how the old and new commit relate; used only when `plainKind` is null
 * @param {{names: string[], defaultKnown: boolean, ownUpstream: string|null}} branches what is known about the remote
 * @returns {{ref: string, kind: string, strict: 'pass'|'refuse', reason: string}}
 */
export function judgeUpdate(update, history, branches) {
  const { ref } = update;
  const plain = plainKind(update);
  const compared = HISTORY_KINDS[history] ?? HISTORY_KINDS.unknown;
  const kind = plain ?? compared.kind;
  const reason = reasonFor({ ref, kind, historyRefusal: plain ? undefined : compared.refusal, branches });
  return { ref, kind, strict: PASSES.includes(reason) ? 'pass' : 'refuse', reason };
}

function reasonFor({ ref, kind, historyRefusal, branches }) {
  if (kind === 'delete') return 'deletes-a-ref';
  if (kind === 'tag') return 'tag';
  const branch = branchName(ref);
  if (branch === null) return 'not-a-branch';
  const isProtected = [...ALWAYS_PROTECTED, ...branches.names].some((name) => name.toLowerCase() === branch.toLowerCase());
  if (isProtected) return 'protected-branch';
  if (historyRefusal) return historyRefusal;
  const mayBeDefault = kind === 'fast-forward' && !branches.defaultKnown;
  if (!mayBeDefault) return 'ordinary-branch';
  return branches.ownUpstream === ref ? FOLLOWED_DEFAULT_UNKNOWN : 'default-branch-unknown';
}

// The life of a claim: the right of one worktree to work on one node. Time alone never frees a node; it only makes a claim
// suspect. Tokens are stored as hashes. Every function runs inside one transaction of state.mjs and gets its time as `now`.
import { createHash, randomBytes } from 'node:crypto';
import { err, idCompare, ok } from './result.mjs';

/** Exit code when a caller has no right to a command, or no longer has one. */
export const RIGHTS_EXIT = 7;
export const SUSPECT_MS = 90 * 60000;
export const MAX_UPDATES = 40;

const hashOf = (token) => createHash('sha256').update(token).digest('hex');
export const isOpen = (db) => db.prepare("SELECT value FROM meta WHERE name = 'state'").get()?.value === 'open';
export const activeClaims = (db) => db.prepare("SELECT * FROM claims WHERE state = 'active'").all().sort((a, b) => idCompare(a.node, b.node));
export const activeClaim = (db, node) => db.prepare("SELECT * FROM claims WHERE state = 'active' AND node = ?").get(node);
const claimsOf = (db, node) => db.prepare('SELECT count(*) AS n FROM claims WHERE node = ?').get(node).n;

/** A claim for output, without its token hash. `lastSign` is the last renewal, or a later commit on its branch. */
export function describe(claim, now, lastSign = claim.renewed_at) {
  const isSuspect = claim.state === 'active' && now.getTime() - Date.parse(lastSign) > SUSPECT_MS;
  return {
    node: claim.node, state: isSuspect ? 'suspect' : claim.state === 'active' ? 'live' : claim.state, holder: claim.holder, host: claim.host, session: claim.session,
    worktree: claim.worktree, branch: claim.branch, takenAt: claim.taken_at, renewedAt: claim.renewed_at, endedAt: claim.ended_at, announcedPr: claim.announced_pr, updates: claim.updates,
  };
}

const closed = () => ({ ...err('no claim can be made yet: the claim store of this plan is new, and somebody may already be at work. Run claim reconcile first'), data: { code: 'store-closed' } });

/** Insert a claim. who: { holder, host, session }. Returns { claim, token }; the token exists nowhere else. */
function insertClaim(db, { node, worktree, branch, who, now }) {
  const token = randomBytes(24).toString('base64url');
  const at = now.toISOString();
  db.prepare("INSERT INTO claims (node, state, token_hash, holder, host, session, worktree, branch, taken_at, renewed_at) VALUES (?, 'active', ?, ?, ?, ?, ?, ?, ?, ?)")
    .run(node, hashOf(token), who.holder, who.host, who.session, worktree, branch, at, at);
  return { claim: activeClaim(db, node), token };
}

/** Claim a node for a worktree. `name` is the usual branch; a later claim on the node gets the next number. */
export function takeClaim(db, { node, worktree, branch, name, who, now }) {
  if (!isOpen(db)) return closed();
  const held = activeClaim(db, node);
  if (held) return { ...err(`${node} is already claimed by ${held.holder} for ${held.worktree}`), data: { code: 'claimed', claim: describe(held, now) } };
  const other = db.prepare("SELECT * FROM claims WHERE state = 'active' AND worktree = ?").get(worktree);
  if (other) return { ...err(`${worktree} already holds a claim on ${other.node}; one worktree works on one node`), data: { code: 'folder-claimed', claim: describe(other, now) } };
  const earlier = claimsOf(db, node);
  return ok(insertClaim(db, { node, worktree, branch: branch ?? (earlier ? `${name}-${earlier + 1}` : name), who, now }));
}

const over = (message, code, claim) => ({ ...err(message), exit: RIGHTS_EXIT, data: { code, ...(claim ? { node: claim.node } : {}) } });

/** The active claim that a token stands for, in the worktree it was made for (null skips that check). */
export function claimByToken(db, token, worktree) {
  const claim = db.prepare('SELECT * FROM claims WHERE token_hash = ?').get(hashOf(String(token)));
  if (!claim) return over('this claim is not valid. Change nothing, and report that to the coordinating session', 'claim-invalid');
  const ended = { 'handed-in': 'was handed in with its pull request', released: 'was given back, or ended by the coordinating session', 'taken-over': 'was taken over by somebody else' }[claim.state];
  if (ended) return over(`the claim on ${claim.node} ${ended}. Stop work on it, push nothing more, and report that to the coordinating session`, 'claim-ended', claim);
  if (worktree !== null && claim.worktree !== worktree) return over(`the claim on ${claim.node} belongs to another folder`, 'claim-elsewhere', claim);
  return ok(claim);
}

export function touchClaim(db, claim, now, { announcedPr, extra, isUpdate = false } = {}) {
  db.prepare('UPDATE claims SET renewed_at = max(renewed_at, ?), updates = updates + ?, announced_pr = coalesce(?, announced_pr), extra = coalesce(?, extra) WHERE seq = ?')
    .run(now.toISOString(), isUpdate ? 1 : 0, announcedPr ?? null, extra ? JSON.stringify(extra) : null, claim.seq);
}

export function endClaim(db, claim, state, now, note = null) {
  db.prepare("UPDATE claims SET state = ?, ended_at = ?, end_note = ? WHERE seq = ? AND state = 'active'").run(state, now.toISOString(), note, claim.seq);
}

/**
 * Open a new store, after the coordinating session has said of every node at work whether somebody holds it. Nobody gets
 * the token of such a held node, so only a takeover ends it.
 */
export function openClaims(db, held, who, now) {
  for (const h of held) if (!activeClaim(db, h.node)) insertClaim(db, { ...h, who, now });
  db.prepare("UPDATE meta SET value = 'open' WHERE name = 'state'").run();
  db.prepare("INSERT INTO meta (name, value) VALUES ('opened_at', ?) ON CONFLICT (name) DO UPDATE SET value = excluded.value").run(now.toISOString());
}

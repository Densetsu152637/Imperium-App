// Intake state shared by intake-gate.mjs and git-guard.mjs: a per-session marker that root has read
// workflows/root-delegation.md. Stored at ${CLAUDE_PLUGIN_DATA}/state/<session>/intake-done. All helpers fail open.
import fs from 'node:fs';
import path from 'node:path';
import { appendCounted, dataDir, safeSegment, str } from './hook-io.mjs';
import { workflowRoot } from './workflow-loader.mjs';

export const MARKER = 'intake-done';
export const RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
const DELEGATION_TAIL = 'workflows/root-delegation.md';

/** Absolute path of root-delegation.md, resolved from the workflow root like workflow-loader.mjs does. */
export function delegationPath(env = process.env) {
  return `${workflowRoot(env).dir}/${DELEGATION_TAIL}`;
}

/** True when a file path names root-delegation.md (separators and case ignored). */
export function isDelegationFile(p) {
  const n = str(p).replace(/\\/g, '/').toLowerCase();
  return n === DELEGATION_TAIL || n.endsWith(`/${DELEGATION_TAIL}`);
}

/** State root, or null when CLAUDE_PLUGIN_DATA or the session id is missing (the gate then fails open). */
function stateRoot(env) {
  return str(env.CLAUDE_PLUGIN_DATA).trim() ? path.join(dataDir(env), 'state') : null;
}

/** Path of the intake marker for a session, or null without a data dir or session id. */
export function markerPath(sessionId, env = process.env) {
  const root = stateRoot(env);
  if (!root || !str(sessionId).trim()) return null;
  return path.join(root, safeSegment(sessionId), MARKER);
}

/** 'done' | 'missing' | 'unknown' (cannot tell: no data dir or session id). */
export function intakeState(sessionId, env = process.env) {
  const file = markerPath(sessionId, env);
  if (!file) return 'unknown';
  try {
    if (fs.existsSync(file)) return 'done';
    // Deny only when the marker could be written later; an unwritable state dir would deny forever.
    const dir = path.dirname(file);
    fs.mkdirSync(dir, { recursive: true });
    // A real write: on Windows accessSync(W_OK) ignores ACLs and a full disk.
    const probe = path.join(dir, `.probe-${process.pid}`);
    fs.writeFileSync(probe, '');
    fs.rmSync(probe, { force: true });
    return 'missing';
  } catch {
    return 'unknown';
  }
}

/** Why intakeState was 'unknown', for hook-errors.jsonl. */
export function unknownReason(sessionId, env = process.env) {
  if (!str(env.CLAUDE_PLUGIN_DATA).trim()) return 'missing CLAUDE_PLUGIN_DATA';
  return str(sessionId).trim() ? 'state dir unwritable' : 'missing session_id';
}

/** Write the intake marker and prune old session state. Returns false when there is no data dir or session id. */
export function markIntake(sessionId, env = process.env) {
  const file = markerPath(sessionId, env);
  if (!file) return false;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${new Date().toISOString()}\n`, 'utf8');
  pruneOldSessions(path.dirname(path.dirname(file)), Date.now());
  return true;
}

/** Remove the intake marker so intake must be redone. Never throws. */
export function clearIntake(sessionId, env = process.env) {
  const file = markerPath(sessionId, env);
  if (!file) return;
  try {
    fs.rmSync(file, { force: true });
  } catch {
    /* fail open */
  }
}

/** Remove session state directories not touched for 7 days. Best effort. */
export function pruneOldSessions(root, now) {
  try {
    for (const dir of fs.readdirSync(root)) {
      const d = path.join(root, dir);
      try {
        if (fs.statSync(d).isDirectory() && now - fs.statSync(d).mtimeMs > RETENTION_MS) fs.rmSync(d, { recursive: true, force: true });
      } catch {
        /* skip */
      }
    }
  } catch {
    /* pruning is best effort */
  }
}

/** The deny text after the `DOCTRINE-DENY:intake:` prefix. */
export function denyBody(env = process.env) {
  return `Root intake is not done. Read ${delegationPath(env)} (the Delegation default section) first, then load the intake skills the work triggers; edits, writes, commits and pushes are allowed after that read.`;
}

/** The full deny reason, with the DOCTRINE-DENY:intake prefix. */
export function denyMessage(env = process.env) {
  return `DOCTRINE-DENY:intake: ${denyBody(env)}`;
}

/** Append one fail-open record to hook-errors.jsonl; skipped when there is no plugin data dir. Never throws. */
export function logFailOpen(hook, input, reason, env = process.env) {
  if (!str(env.CLAUDE_PLUGIN_DATA).trim()) return;
  try {
    appendCounted(path.join(dataDir(env), 'hook-errors.jsonl'), {
      ts: new Date().toISOString(),
      hook,
      event: str(input?.hook_event_name),
      tool: str(input?.tool_name),
      session_id: str(input?.session_id),
      reason,
    });
  } catch {
    /* logging must never affect behavior */
  }
}

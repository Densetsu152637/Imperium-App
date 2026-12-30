// Process and logging seams of the merge train. The real implementations; tests inject stubs through run's `deps`.
import { execFileSync } from 'node:child_process';
import { programPath, withoutGitLocation } from '../lib/helpers.mjs';

/** Progress line on stderr. */
export const log = (...a) => console.error('[merge-train]', ...a);
/** Resolve after `ms` milliseconds. */
export const realSleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Run a command and return its trimmed stdout; throws on failure. */
export function realSh(cmd, args, opts = {}) {
  return execFileSync(programPath(cmd), args, {
    cwd: opts.cwd, env: withoutGitLocation(), encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 64 * 1024 * 1024,
  }).trim();
}
/** Run a command; `{ ok, out }` with stdout on success or the error text on failure. */
export function realTryRun(cmd, args, opts) {
  try {
    return { ok: true, out: realSh(cmd, args, opts) };
  } catch (e) {
    return { ok: false, out: String(e.stderr || e.stdout || e.message).trim() };
  }
}

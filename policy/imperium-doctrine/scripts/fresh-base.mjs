#!/usr/bin/env node
// Fresh-base worktrees (skills/worktrees/SKILL.md, admission; skills/git-usage/SKILL.md, scope and preflight).
//   node scripts/fresh-base.mjs admit --repo <checkout> --branch <name> --path <worktree> [--base <name>] [--remote <name>] [--no-fetch] [--dry-run]
//   node scripts/fresh-base.mjs check --path <worktree> --base-sha <sha>
// admit fetches the remote base, cuts the worktree from the fetched tip and prints its record (base_sha, fetched,
// fallback_reason). Offline it falls back to the remote-tracking base (else the local base) and records why. check prints a warning when base_sha is
// not an ancestor of HEAD. Neither command denies work or rebases anything.
// Exit 0: done, or a warning from check. 2: usage or git error (for admit, also a failed worktree add).
import { execFileSync } from 'node:child_process';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { isMain, withoutGitLocation } from './hooks/lib/hook-io.mjs';
import { admit, check } from './fresh-base/base.mjs';

const OPTIONS = {
  repo: { type: 'string' }, branch: { type: 'string' }, path: { type: 'string' }, base: { type: 'string' },
  remote: { type: 'string' }, 'base-sha': { type: 'string' }, 'no-fetch': { type: 'boolean' }, 'dry-run': { type: 'boolean' },
};

/**
 * Run git (or another command) and return { ok, status, out }; never throws. GIT_TERMINAL_PROMPT=0 and GCM_INTERACTIVE=never (Git Credential Manager's GUI prompt) make an
 * auth-required remote fail at once, so the admission fetch falls back offline instead of waiting on a prompt.
 */
export function runGit(cmd, args) {
  try {
    const env = { ...withoutGitLocation(), GIT_TERMINAL_PROMPT: '0', GCM_INTERACTIVE: 'never' };
    const out = execFileSync(cmd, args, { encoding: 'utf8', env, stdio: ['ignore', 'pipe', 'pipe'], timeout: 120000, windowsHide: true, maxBuffer: 16 * 1024 * 1024 });
    return { ok: true, status: 0, out: out.trim() };
  } catch (e) {
    return { ok: false, status: typeof e.status === 'number' ? e.status : null, out: String(e.stderr || e.stdout || e.message).trim() };
  }
}

/** Run the CLI; returns { code, out }. */
export function main(argv, run = runGit) {
  let parsed;
  try {
    parsed = parseArgs({ args: argv, options: OPTIONS, strict: true, allowPositionals: true });
  } catch (e) {
    return { code: 2, out: `error: ${e.message}` };
  }
  const [command, ...rest] = parsed.positionals;
  const v = parsed.values;
  if (rest.length) return { code: 2, out: `error: unexpected argument ${rest[0]}` };
  if (command === 'admit') {
    if (!v.repo || !v.branch || !v.path) return { code: 2, out: 'error: admit needs --repo <checkout>, --branch <name> and --path <worktree>' };
    const r = admit(run, {
      repo: path.resolve(v.repo), branch: v.branch, path: path.resolve(v.path), base: v.base ?? 'main',
      remote: v.remote ?? 'origin', fetch: !v['no-fetch'], dryRun: Boolean(v['dry-run']),
    });
    if (!r.ok) return { code: 2, out: JSON.stringify({ error: r.error, record: r.record ?? null }, null, 2) };
    return { code: 0, out: JSON.stringify(r.record, null, 2) };
  }
  if (command === 'check') {
    if (!v.path) return { code: 2, out: 'error: check needs --path <worktree> and --base-sha <sha>' };
    const r = check(run, { path: path.resolve(v.path), baseSha: v['base-sha'] });
    if (!r.ok) return { code: 2, out: `error: ${r.error}` };
    return { code: 0, out: JSON.stringify({ head: r.head, warning: r.warning }, null, 2) };
  }
  return { code: 2, out: 'error: give a command: admit or check' };
}

if (isMain(import.meta.url)) {
  const r = main(process.argv.slice(2));
  process.stdout.write(`${r.out}\n`);
  process.exitCode = r.code;
}

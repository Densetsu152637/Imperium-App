#!/usr/bin/env node
// Retire merged worktrees with their build output (skills/worktrees/retirement.md; mechanics in scripts/README.md).
//   node scripts/retire.mjs --path <worktree> [--path ...] [--merged-head <sha> ...] [options]   retire these now
//   node scripts/retire.mjs --sweep --checkout <any checkout of the repo> [options]              backstop sweep
// Options: --integration <ref> (default <remote>/HEAD, else <remote>/main), --remote <name> (default origin),
//          --no-fetch, --no-gh, --dry-run.
// Prints a JSON record per worktree and the bytes freed. Exit 0: every named worktree retired (or, for a sweep, the
// sweep ran); 1: a named worktree was retained; 2: usage or git error. Run it from outside the worktrees it removes.
import { execFileSync } from 'node:child_process';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { isMain, withoutGitLocation } from './hooks/lib/hook-io.mjs';
import { retire } from './retire/retire.mjs';

const OPTIONS = {
  path: { type: 'string', multiple: true }, 'merged-head': { type: 'string', multiple: true }, sweep: { type: 'boolean' },
  checkout: { type: 'string' }, integration: { type: 'string' }, remote: { type: 'string' },
  'no-fetch': { type: 'boolean' }, 'no-gh': { type: 'boolean' }, 'dry-run': { type: 'boolean' },
};

/** Run a command; { ok, out } with stdout, or the error text. Never throws. */
export function runCommand(cmd, args, opts = {}) {
  try {
    const out = execFileSync(cmd, args, { cwd: opts.cwd, env: withoutGitLocation(), encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 120000, windowsHide: true, maxBuffer: 64 * 1024 * 1024 });
    return { ok: true, out: out.trim() };
  } catch (e) {
    return { ok: false, out: String(e.stderr || e.stdout || e.message).trim() };
  }
}

/** The integration ref: the given one, else <remote>/HEAD when it resolves, else <remote>/main. */
function integrationRef(run, v, cwd) {
  if (v.integration) return v.integration;
  const remote = v.remote ?? 'origin';
  const head = run('git', ['symbolic-ref', '--short', `refs/remotes/${remote}/HEAD`], { cwd });
  return head.ok && head.out ? head.out : `${remote}/main`;
}

/** Run the CLI; returns { code, out }. */
export function main(argv, run = runCommand, cwd = process.cwd()) {
  let parsed;
  try {
    parsed = parseArgs({ args: argv, options: OPTIONS, strict: true, allowPositionals: false });
  } catch (e) {
    return { code: 2, out: `error: ${e.message}` };
  }
  const v = parsed.values;
  const paths = v.path?.map((p) => path.resolve(p));
  if (!v.sweep && !paths?.length) return { code: 2, out: 'error: give --path <worktree> or --sweep --checkout <dir>' };
  if (v.sweep && paths?.length) return { code: 2, out: 'error: --sweep and --path do not mix' };
  const checkout = path.resolve(v.checkout ?? (paths ? paths[0] : cwd));
  const r = retire(run, {
    checkout, cwd, paths: v.sweep ? null : paths, remote: v.remote, fetch: !v['no-fetch'], useGh: !v['no-gh'],
    dryRun: Boolean(v['dry-run']), integration: integrationRef(run, v, checkout),
    mergedHeads: new Set(v['merged-head'] ?? []),
  });
  if (!r.ok) return { code: 2, out: `error: ${r.error}` };
  const retainedNamed = !v.sweep && r.value.records.some((x) => x.status !== 'retired' && x.status !== 'would retire');
  return { code: retainedNamed ? 1 : 0, out: JSON.stringify(r.value, null, 2) };
}

if (isMain(import.meta.url)) {
  const r = main(process.argv.slice(2));
  process.stdout.write(`${r.out}\n`);
  process.exitCode = r.code;
}

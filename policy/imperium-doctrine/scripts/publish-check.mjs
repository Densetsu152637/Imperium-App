#!/usr/bin/env node
// Publish check (check mode only): verify a branch before it is pushed or its PR opened or readied. Reads only.
//   node publish-check.mjs --repo <path> --branch <name> --reviewed-head <sha>
//        [--claimed-path <path> ...] [--pr-body <file>] [--attribution <regex>] [--remote <name>] [--base <branch>]
// Prints a JSON report ({ clean, head, reviewedHeadMatches, aheadOfReviewed, pathsClaimedNotInCommit,
// pathsInCommitNotClaimed, prBodyFields, pushRef, ready }). Exit 0 when ready, 1 when not, 2 on a usage or git error.
// It never pushes. A caller with a result-file format of its own passes { checkResult } to main(), which enables
// --result <file> and --pointer <line> and adds pointerMatchesFile to the report.
import { parseArgs } from 'node:util';
import { isMain } from './lib/helpers.mjs';
import { runCheck } from './publish-check/check.mjs';

const OPTIONS = {
  repo: { type: 'string' }, branch: { type: 'string' }, 'reviewed-head': { type: 'string' }, result: { type: 'string' },
  'claimed-path': { type: 'string', multiple: true }, pointer: { type: 'string' }, 'pr-body': { type: 'string' },
  remote: { type: 'string' }, base: { type: 'string' }, help: { type: 'boolean' }, attribution: { type: 'string' },
};
const USAGE = 'usage: node publish-check.mjs --repo <path> --branch <name> --reviewed-head <sha> [--claimed-path <p> ...] [--pr-body <file>] [--attribution <regex>] [--remote <name>] [--base <branch>]';

/** Parse argv into runCheck options: Result of the options. */
export function parse(argv) {
  let v;
  try {
    v = parseArgs({ args: argv, options: OPTIONS, allowPositionals: false }).values;
  } catch (e) {
    return { ok: false, error: e.message };
  }
  if (v.help) return { ok: true, help: true };
  let attribution;
  try {
    attribution = v.attribution === undefined ? undefined : new RegExp(v.attribution, 'i');
  } catch {
    return { ok: false, error: '--attribution is not a valid regular expression' };
  }
  return {
    ok: true,
    value: { repo: v.repo, branch: v.branch, reviewedHead: v['reviewed-head'], claimedResult: v.result, claimedPaths: v['claimed-path'] ?? [], pointer: v.pointer, prBody: v['pr-body'], remote: v.remote, base: v.base, attribution },
  };
}

/** CLI entry: returns the exit code and prints the report. */
export function main(argv, out = console, { checkResult, attribution } = {}) {
  const a = parse(argv);
  if (a.ok && a.help) { out.log(USAGE); return 0; }
  if (!a.ok) { out.error(a.error.startsWith('usage') ? a.error : `error: ${a.error}\n${USAGE}`); return 2; }
  const r = runCheck({ ...a.value, checkResult, attribution: a.value.attribution ?? attribution });
  if (!r.ok) { out.error(`error: ${r.error}`); return 2; }
  out.log(JSON.stringify(r.value, null, 2));
  return r.value.ready ? 0 : 1;
}

if (isMain(import.meta.url)) process.exit(main(process.argv.slice(2)));

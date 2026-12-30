#!/usr/bin/env node
// Doctrine's publish check: the pinned publish-check with Doctrine's result-file check and attribution rule.
//   node scripts/publish-check-doctrine.mjs --repo <path> --branch <name> --reviewed-head <sha> --result <file>
//        [--claimed-path <path> ...] [--pointer "<RESULT line>"] [--pr-body <file>] [--remote <name>] [--base <branch>]
// Exit 0 when ready, 1 when not, 2 on a usage or git error. It reads only.
import path from 'node:path';
import { isMain } from './hooks/lib/hook-io.mjs';
import { countVerdicts, parsePointer, pointerTaskId, readResultFile } from './hooks/lib/report-inbox.mjs';
import { main as publishCheck, parse } from './publish-check.mjs';

const USAGE = 'usage: node scripts/publish-check-doctrine.mjs --repo <path> --branch <name> --reviewed-head <sha> --result <file> [--claimed-path <p> ...] [--pointer <line>] [--pr-body <file>] [--remote <name>] [--base <branch>]';
export const ATTRIBUTION = /Generated with \[?Claude Code/i;

/** Compare the pointer line with the result file; true only when the file is valid and every part agrees. */
export function checkResult(resultFile, pointer, env) {
  const file = readResultFile(resultFile, env);
  if (!file.ok) return { match: false, problem: file.error };
  if (!pointer) return { match: true, problem: null };
  const p = parsePointer(pointer);
  if (!p.ok) return { match: false, problem: p.error };
  const r = file.value;
  const c = countVerdicts(r);
  const problems = [
    pointerTaskId(r.task_id) !== p.value.taskId && 'task id differs',
    r.status !== p.value.status && 'status differs',
    (c.passed !== p.value.passed || c.total !== p.value.total) && `counts differ (file ${c.passed}/${c.total}, pointer ${p.value.passed}/${p.value.total})`,
    path.resolve(p.value.file) !== path.resolve(resultFile) && 'pointer names another file',
  ].filter(Boolean);
  return { match: problems.length === 0, problem: problems.join('; ') || null };
}

/** CLI entry: returns the exit code and prints the report. */
export function main(argv, out = console) {
  if (parse(argv).help) { out.log(USAGE); return 0; }
  return publishCheck(argv, out, { checkResult, attribution: ATTRIBUTION });
}

if (isMain(import.meta.url)) process.exit(main(process.argv.slice(2)));

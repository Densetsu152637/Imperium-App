#!/usr/bin/env node
import path from 'node:path';
import { parseArgs } from 'node:util';
import { localPath } from './pursue/check-in/files.mjs';
import { runSeed } from './pursue/ledger-seed.mjs';
import { tryCatch } from './pursue/result.mjs';
import { isMain } from './hooks/lib/hook-io.mjs';

const USAGE = 'node scripts/pursue-ledger.mjs seed --data-dir <absolute local path> --file <absolute local path>';
const OPTIONS = { 'data-dir': { type: 'string' }, file: { type: 'string' } };

/** Run a historical import using only the explicitly supplied local paths. */
export function main(argv) {
  if (argv.length === 1 && argv[0] === '--help') return { code: 0, out: USAGE };
  const invalid = { code: 2, out: 'error: usage: ' + USAGE };
  const parsed = tryCatch(() => parseArgs({
    args: argv, options: OPTIONS, allowPositionals: true, strict: true, tokens: true,
  }));
  if (!parsed.ok) return invalid;
  const { values, positionals, tokens } = parsed.value;
  if (positionals.length !== 1 || positionals[0] !== 'seed') return invalid;
  if (tokens.filter(({ kind }) => kind === 'option').length !== 2) return invalid;
  const data = localPath(values['data-dir']);
  const file = localPath(values.file);
  if (!data || !file) return invalid;
  return runSeed(file, { DOCTRINE_DATA_DIR: data });
}

if (isMain(import.meta.url)) {
  const { code, out } = main(process.argv.slice(2));
  (code === 0 ? process.stdout : process.stderr).write(out + '\n');
  process.exitCode = code;
}

#!/usr/bin/env node
// Merge train for repositories without GitHub's native merge queue (personal-account repositories).
// No dependencies; shells out to git and gh. See --help.
//
// A train merges several ready PR heads into one throwaway branch cut from the base, waits for CI on that one
// head, then squash-merges each PR. A red train is bisected by halves down to the culprit PR or PRs. The train's
// combined run is the freshness check, so PR branches are never updated.
//
// The parts live in scripts/merge-train/: args, classify, merger, io and train.
import { HELP, parseArgs } from './merge-train/args.mjs';
import { INFRA, classify, halves, provenance } from './merge-train/classify.mjs';
import { makeMerger } from './merge-train/merger.mjs';
import { run } from './merge-train/train.mjs';
import { isMain } from './hooks/lib/hook-io.mjs';

// The public API of the script; tests import these names from this file.
export { INFRA, classify, halves, makeMerger, parseArgs, provenance, run };

/** CLI entry point: parse, run, print the JSON summary and exit with 0 (clean), 1 (culprit, stop or error) or 2 (usage). */
async function main() {
  let o;
  try {
    o = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error(`error: ${e.message}\n\n${HELP}`);
    process.exit(2);
  }
  if (o.help) {
    console.log(HELP);
    return;
  }
  let summary;
  try {
    summary = await run(o); // throws only for preflight errors
  } catch (e) {
    console.error(`error: ${e.message}`);
    process.exit(2);
  }
  console.log(JSON.stringify(summary, null, 2));
  process.exit(summary.culprits.length || summary.stopped || summary.error ? 1 : 0);
}

if (isMain(import.meta.url)) main();

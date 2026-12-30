// Started by launch.sh for one push. Reads the refs Git hands a pre-push hook and writes one log line that says what
// strict rules would have decided. It decides nothing: launch.sh ignores its exit code and output.
import path from 'node:path';
import { branchFacts, compareHistory, gitReader, repositoryName } from './facts.mjs';
import { useGrants } from './grants.mjs';
import { appendRecord } from './log.mjs';
import { cleanRemote } from './remote.mjs';
import { FOLLOWED_DEFAULT_UNKNOWN, judgeUpdate, parseUpdates, plainKind } from './rules.mjs';

/** Total time for the Git queries; launch.sh ends the whole process two seconds later. */
const QUERY_TIME_MS = 4000;
const LARGEST_INPUT = 4 * 1024 * 1024;
const MOST_COMPARED = 50;
const MOST_LOGGED = 20;
const LONGEST_NAME = 200;

async function readInput(stream) {
  const chunks = [];
  let size = 0;
  for await (const chunk of stream) {
    size += chunk.length;
    if (size > LARGEST_INPUT) break;
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString('utf8');
}

/** One verdict per update, in order. Past the limit the history is not compared, and the verdict says so. */
async function judgeAll(git, updates, branches) {
  const verdicts = [];
  let compared = 0;
  for (const update of updates) {
    const needsHistory = plainKind(update) === null && compared < MOST_COMPARED;
    if (needsHistory) compared += 1;
    verdicts.push(judgeUpdate(update, needsHistory ? await compareHistory(git, update) : 'unknown', branches));
  }
  return verdicts;
}

function grantState(folder, push) {
  if (!push.updates.length) return 'not-needed';
  return useGrants(folder, push) ? 'matched' : 'missing';
}

async function main([name = '', url = name], stream) {
  const updates = parseUpdates(await readInput(stream));
  if (!updates.length) return;
  const now = Date.now();
  const git = gitReader(process.cwd(), () => now + QUERY_TIME_MS - Date.now());
  const repository = await repositoryName(git, process.cwd());
  const verdicts = await judgeAll(git, updates, await branchFacts(git, name, url));
  const isRefused = ({ strict }) => strict === 'refuse';
  const refused = verdicts.filter(isRefused);
  const root = path.dirname(import.meta.dirname);
  const push = { session: process.env.CLAUDE_CODE_SESSION_ID, url, now, updates: updates.filter((_, i) => isRefused(verdicts[i])) };
  // The refs worth a look come first, so that the limit cuts the ordinary ones.
  const isUncertain = ({ reason }) => reason === FOLLOWED_DEFAULT_UNKNOWN;
  const passed = verdicts.filter((verdict) => !isRefused(verdict));
  const refs = [...refused, ...passed.filter(isUncertain), ...passed.filter((verdict) => !isUncertain(verdict))];
  appendRecord(path.join(root, 'log'), {
    schema: 'doctrine-push/1',
    time: new Date(now).toISOString(),
    repository: repository.slice(0, LONGEST_NAME),
    remote: cleanRemote(url),
    strict: refused.length ? 'refuse' : 'pass',
    grant: grantState(path.join(root, 'grants'), push),
    refs: refs.slice(0, MOST_LOGGED).map((verdict) => ({ ...verdict, ref: verdict.ref.slice(0, LONGEST_NAME) })),
    refCount: refs.length,
    refusedCount: refused.length,
  }, now);
}

try {
  await main(process.argv.slice(2), process.stdin);
} finally {
  process.exit(0);
}

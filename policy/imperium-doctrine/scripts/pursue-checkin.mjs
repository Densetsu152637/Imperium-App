#!/usr/bin/env node
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { dataDir } from './hooks/lib/data-dir.mjs';
import { BACKLOG_DEFAULTS, BACKLOG_QUEUED_MAX } from './pursue/check-in/backlog-runs.mjs';
import { isPathId, localPath } from './pursue/check-in/files.mjs';
import { isRepository } from './pursue/check-in/records.mjs';
import { report } from './pursue/check-in/report.mjs';
import { err, ok, tryCatch } from './pursue/result.mjs';
import { isMain } from './hooks/lib/hook-io.mjs';

const USAGE = [
  'node scripts/pursue-checkin.mjs collect --session <id> [--data-dir <absolute path>]',
  '  [--goal <id> [--goal-file <absolute path>]] [--claude-project <absolute path>]',
  '  [--claude-live-json <absolute path>] [--imperium-json <absolute path>] [--hardware-root <absolute path>]',
  '  [--repo <owner/name> | --github-json <absolute path>] [--silent-after-min <1..1440>]',
  '  [--pool-json <absolute path>] [--backlog-json <absolute path>]',
  '  [--backlog-queued <1..' + BACKLOG_QUEUED_MAX + '>] [--backlog-minutes <1..1440>]',
  'node scripts/pursue-checkin.mjs report --session <id> [--data-dir <absolute path>] [--max-age-sec <1..86400>]',
].join('\n');

const PATHS = {
  'goal-file': 'goalFile', 'claude-project': 'claudeProject', 'claude-live-json': 'claudeLiveJson',
  'imperium-json': 'imperiumJson',
  'hardware-root': 'hardwareRoot', 'github-json': 'githubJson', 'pool-json': 'poolJson', 'backlog-json': 'backlogJson',
};
const SHARED = ['session', 'data-dir'];
const COLLECT = [...Object.keys(PATHS), 'goal', 'repo', 'silent-after-min', 'backlog-queued', 'backlog-minutes'];
const REPORT = ['max-age-sec'];
const OPTIONS = Object.fromEntries([...SHARED, ...COLLECT, ...REPORT].map((key) => [key, { type: 'string' }]));

function integer(value, fallback, max) {
  if (value === undefined) return fallback;
  return /^\d+$/.test(value) && Number(value) >= 1 && Number(value) <= max ? Number(value) : null;
}

function parseCollect(values, shared) {
  const mapped = {};
  for (const [flag, name] of Object.entries(PATHS)) {
    if (values[flag] === undefined) continue;
    const absolute = localPath(values[flag]);
    if (!absolute) return err('--' + flag + ' needs a native absolute path');
    mapped[name] = absolute;
  }
  if (values.goal !== undefined && (!isPathId(values.goal) || values.goal.length > 80)) return err('invalid goal id');
  if (mapped.goalFile && !values.goal) return err('--goal-file requires --goal');
  if (values.repo !== undefined && !isRepository(values.repo)) return err('--repo needs a GitHub owner/name');
  if (values.repo && mapped.githubJson) return err('choose --repo or --github-json');
  const silentAfterMin = integer(values['silent-after-min'], 20, 1440);
  if (silentAfterMin === null) return err('invalid --silent-after-min');
  const queued = integer(values['backlog-queued'], BACKLOG_DEFAULTS.queued, BACKLOG_QUEUED_MAX);
  const minutes = integer(values['backlog-minutes'], BACKLOG_DEFAULTS.minutes, 1440);
  if (queued === null || minutes === null) return err('invalid backlog threshold');
  const backlogThresholds = { queued, minutes };
  const hardwareRoot = mapped.hardwareRoot ?? localPath(path.join(os.homedir(), '.claude', 'hardware-lock'));
  return ok({ ...shared, ...mapped, hardwareRoot, goal: values.goal, repo: values.repo, silentAfterMin, backlogThresholds });
}

function parseCommand(argv, env) {
  const parsed = tryCatch(() => parseArgs({ args: argv, allowPositionals: true, strict: true, options: OPTIONS, tokens: true }));
  if (!parsed.ok) return err('invalid arguments');
  const { positionals, values, tokens } = parsed.value;
  const [command] = positionals;
  if (positionals.length !== 1 || !['collect', 'report'].includes(command)) return err('choose collect or report');
  const flags = tokens.filter((token) => token.kind === 'option').map((token) => token.name);
  const allowed = [...SHARED, ...(command === 'collect' ? COLLECT : REPORT)];
  if (new Set(flags).size !== flags.length || flags.some((key) => !allowed.includes(key))) return err('unexpected or repeated option');
  if (!isPathId(values.session)) return err('--session needs a portable session id');
  const data = localPath(values['data-dir'] ?? dataDir(env));
  if (!data) return err('--data-dir needs a native absolute path');
  const shared = { command, data, session: values.session };
  if (command === 'collect') return parseCollect(values, shared);
  const maxAgeSec = integer(values['max-age-sec'], 120, 86_400);
  return maxAgeSec === null ? err('invalid --max-age-sec') : ok({ ...shared, maxAgeSec });
}

/** Run the portable check-in CLI. A report loads only a snapshot and uses no observation adapters. */
export async function main(argv, env = process.env, dependencies = {}) {
  if (argv.length === 1 && argv[0] === '--help') return { code: 0, out: USAGE };
  const parsed = parseCommand(argv, env);
  if (!parsed.ok) return { code: 2, out: 'error: ' + parsed.error + '\n' + USAGE };
  const input = parsed.value;
  if (input.command === 'report') return report(input, dependencies.clock?.());
  const { collect } = await import('./pursue/check-in/collect.mjs');
  const saved = await collect(input, env, dependencies);
  return saved.ok
    ? { code: 0, out: 'Pursue check-in snapshot saved for ' + input.session }
    : { code: 1, out: 'Pursue check-in snapshot: ' + saved.error };
}

if (isMain(import.meta.url)) {
  const { code, out } = await main(process.argv.slice(2));
  (code === 0 ? process.stdout : process.stderr).write(out + '\n');
  process.exitCode = code;
}

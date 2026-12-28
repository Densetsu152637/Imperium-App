#!/usr/bin/env node
// Times warm against fresh local verification of this repository (docs/11, "Timing local
// verification"). It builds a lot: run it only on an otherwise idle computer, under one exclusive
// cpu lease, with the toolchain of rust-toolchain.toml.
//   node scripts/measure-local-verify.mjs list
//   node scripts/measure-local-verify.mjs run --work <dir> --out <results.json> [--only <group>]
//   node scripts/measure-local-verify.mjs report <results.json>
// --work holds the scratch worktrees and every build directory; it must be on the disk of the
// repository. Groups: edit, full, incremental, parallel. It removes the worktrees it made.
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { committedMiB } from './idle-sample.mjs';

// The go rule, fixed before any timing.
export const GO = { firstResultSeconds: 180, firstResultShare: 0.5, fullSavingSeconds: 240, throughput: 1.6, rival: 0.2 };

const CORE = { file: 'crates/imperium-core/src/lib.rs', after: 'pub fn run_limit_if_asked() {' };
const CLI = { file: 'crates/imperium-cli/src/main.rs', after: 'fn run(cli: Cli) -> anyhow::Result<()> {' };
const MARKER = /^ {4}std::hint::black_box\(\d+u8\);$/;
const marker = (value) => `    std::hint::black_box(${value}u8);`;
// The measurement's own sccache server, so that it neither reads nor stops the computer's.
const SCCACHE_PORT = '4227';

const cargo = (...args) => ['cargo', ...args];
const clippy = (pkg) => cargo('clippy', '-p', pkg, '--all-targets', '--locked', '--', '-D', 'warnings');
const tests = (pkg, ...names) => cargo('test', '-p', pkg, '--locked', ...names.flatMap((n) => ['--test', n]));
const FULL = ['bash', 'scripts/check-rust.sh'];
const NEXTEST = cargo('nextest', 'run', '--workspace', '--locked');

// A step: {edit?, revert?, ref?, commands, measured}. Steps of one case share its checkout and
// build directory; an unmeasured step warms them.
export function plan() {
  const cases = [];
  // No case uses a compiler wrapper unless it says so: an empty RUSTC_WRAPPER overrides the one a
  // cargo config of the computer names.
  const add = (group, id, { env = {}, seed }, steps) =>
    cases.push({ group, id, env: { RUSTC_WRAPPER: '', ...env }, seed, steps });
  const warmup = (commands) => ({ commands, measured: false });
  // An sccache case starts with an empty cache of its own and warms it with `seed`: the same commands
  // on the unedited commit in another worktree.
  for (const [crate, edit, names] of [['imperium-core', CORE, ['budgets', 'checkpoints']], ['imperium-cli', CLI, ['version']]]) {
    const commands = [clippy(crate), tests(crate, ...names)];
    add('edit', `${crate} fresh worktree with sccache`,
      { env: { RUSTC_WRAPPER: 'sccache', CARGO_INCREMENTAL: '0' }, seed: commands },
      [{ edit, commands, measured: true }]);
    add('edit', `${crate} warm checkout`, {}, [warmup(commands), { edit, commands, measured: true }]);
  }
  add('full', 'check-rust.sh fresh', {}, [{ commands: [FULL], measured: true }]);
  add('full', 'check-rust.sh warm', {}, [warmup([FULL]), { edit: CORE, commands: [FULL], measured: true }]);
  add('full', 'nextest warm', {}, [warmup([NEXTEST]), { edit: CORE, commands: [NEXTEST], measured: true }]);
  const build = cargo('build', '--workspace', '--all-targets', '--locked');
  add('full', 'apply, build, revert, build', {}, [warmup([build]),
    { edit: CORE, commands: [build], measured: true }, { revert: CORE, commands: [build], measured: true }]);
  add('full', 'checkout away, build, back, build', {}, [warmup([build]),
    { ref: 'HEAD~1', commands: [build], measured: true }, { ref: 'HEAD', commands: [build], measured: true }]);
  // The rival of a fixed-path pool: a second worktree filled from sccache with a base directory.
  const rival = { RUSTC_WRAPPER: 'sccache', CARGO_INCREMENTAL: '0', SCCACHE_BASEDIRS: '{work}' };
  add('full', 'sccache base directory, second worktree', { env: rival, seed: [build] },
    [{ edit: CORE, commands: [build], measured: true }]);
  for (const incremental of ['1', '0']) {
    const env = { CARGO_INCREMENTAL: incremental };
    const check = cargo('check', '-p', 'imperium-core', '--locked');
    add('incremental', `no-op check, incremental ${incremental}`, { env },
      [warmup([check]), ...Array.from({ length: 5 }, () => ({ commands: [check], measured: true }))]);
    add('incremental', `one-line edit, incremental ${incremental}`, { env },
      // A new value each time, so that no edit returns to a text already compiled.
      [warmup([check]), ...Array.from({ length: 5 }, (_, i) => ({ edit: CORE, value: i + 1, commands: [check], measured: true }))]);
  }
  return cases;
}

// The parallel cases: N checkouts at once, each running the same tests, and one test target five
// times at once in one checkout.
export const PARALLEL = [
  { id: '1 checkout at -j 24', checkouts: 1, jobs: 24 },
  { id: '2 checkouts at -j 12', checkouts: 2, jobs: 12 },
  { id: '4 checkouts at -j 6', checkouts: 4, jobs: 6 },
  { id: 'one test target five times in parallel', checkouts: 1, jobs: 24, copies: 5 },
];
const parallelCommand = (jobs) => tests('imperium-core', 'budgets', 'checkpoints').concat('-j', String(jobs));

export function applyEdit(text, { after }, remove = false, value = 0) {
  const lines = text.split('\n');
  const at = lines.findIndex((line) => line.trimEnd() === after);
  if (at < 0) throw new Error(`no line "${after}" to edit after`);
  const has = MARKER.test(lines[at + 1] ?? '');
  if (has) lines.splice(at + 1, 1);
  if (!remove) lines.splice(at + 1, 0, marker(value));
  return lines.join('\n');
}

// The environment of a case's commands. Without the case's own values no compiler wrapper runs.
export const rowEnvironment = (base, values = {}, work = '') => ({
  ...base,
  RUSTC_WRAPPER: '',
  ...Object.fromEntries(Object.entries(values).map(([name, value]) => [name, value.replace('{work}', work)])),
});

// What a row's cache state is recorded as.
export const cacheState = (env) => ({
  wrapper: env.RUSTC_WRAPPER || 'none',
  incremental: env.CARGO_INCREMENTAL ?? 'cargo default',
});

export function cacheCounts(stats) {
  const count = (name) => stats.match(new RegExp(`^Cache ${name}\\s+(\\d+)\\s*$`, 'm'))?.[1] ?? '?';
  return `${count('hits')} hits, ${count('misses')} misses`;
}

export const median = (list) => {
  const sorted = [...list].sort((a, b) => a - b);
  return (sorted[(sorted.length - 1) >> 1] + sorted[sorted.length >> 1]) / 2;
};

// results: [{id, ok, seconds, firstResultSeconds}], one per measured step (the steps of a case in
// order). Returns the verdict of the go rule, or what is missing.
export function decide(results) {
  const first = (id) => results.find((r) => r.id === id && r.ok);
  const fresh = first('imperium-core fresh worktree with sccache');
  const warm = first('imperium-core warm checkout');
  const fullFresh = first('check-rust.sh fresh');
  const fullWarm = first('check-rust.sh warm');
  if (!fresh?.firstResultSeconds || !warm?.firstResultSeconds || !fullFresh || !fullWarm) {
    return { decided: false, why: 'a passing row of the go rule is missing' };
  }
  const targeted = warm.firstResultSeconds < GO.firstResultSeconds
    && warm.firstResultSeconds <= GO.firstResultShare * fresh.firstResultSeconds;
  const full = fullFresh.seconds - fullWarm.seconds >= GO.fullSavingSeconds;
  const one = first('1 checkout at -j 24');
  const two = first('2 checkouts at -j 12');
  const second = first('sccache base directory, second worktree');
  const build = first('apply, build, revert, build');
  return {
    decided: true,
    pool: targeted && full,
    targeted,
    full,
    // Throughput: two checkouts finish two runs in the time of one of them.
    twoCheckouts: one && two ? (2 * one.seconds) / two.seconds >= GO.throughput && two.agree : null,
    // The rival wins when a second worktree from sccache is within 20% of the fixed-path build.
    rivalWins: second && build ? second.seconds <= build.seconds * (1 + GO.rival) : null,
  };
}

const RESULT_LINE = /^(test \S.* \.\.\. |\s+(PASS|FAIL) \[)/m;

function execute(command, { cwd, env }) {
  return new Promise((resolve) => {
    const started = Date.now();
    let firstResult = null;
    const child = spawn(command[0], command.slice(1), { cwd, env, stdio: ['ignore', 'pipe', 'inherit'] });
    child.stdout.on('data', (chunk) => {
      if (firstResult === null && RESULT_LINE.test(String(chunk))) firstResult = Date.now();
    });
    child.on('error', () => resolve({ code: 1, started, ended: Date.now(), firstResult }));
    child.on('close', (code) => resolve({ code, started, ended: Date.now(), firstResult }));
  });
}

// The commands of one step one after another; times are from the step's start.
async function step(commands, options) {
  const started = Date.now();
  let firstResult = null;
  let ok = true;
  for (const command of commands) {
    const done = await execute(command, options);
    firstResult ??= done.firstResult;
    if (done.code !== 0) {
      ok = false;
      break;
    }
  }
  return {
    ok,
    seconds: (Date.now() - started) / 1000,
    firstResultSeconds: firstResult === null ? null : (firstResult - started) / 1000,
  };
}

// The results file across invocations: only one commit and toolchain, the rows of a case that is
// run again replaced, the peak memory kept.
export function recorder(previous, head, toolchain) {
  if (previous && (previous.head !== head || previous.toolchain !== toolchain)) {
    throw new Error(`--out holds timings of ${previous.head} with ${previous.toolchain}, this run is ${head} with ${toolchain}: use another file`);
  }
  let results = previous?.results ?? [];
  let peak = previous?.peakCommittedMiB ?? 0;
  return {
    replace: (id) => { results = results.filter((r) => r.id !== id); },
    add: (row) => { results.push(row); },
    sample: (mib) => { peak = Math.max(peak, Number(mib) || 0); },
    data: () => ({ head, toolchain, peakCommittedMiB: peak, results }),
  };
}

const git = (cwd, ...args) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();

async function run({ work, out, only }) {
  const repo = git(process.cwd(), 'rev-parse', '--show-toplevel');
  const root = path.resolve(work);
  if (path.parse(root).root.toLowerCase() !== path.parse(path.resolve(repo)).root.toLowerCase()) {
    throw new Error('--work must be on the disk of the repository');
  }
  fs.mkdirSync(root, { recursive: true });
  const head = git(repo, 'rev-parse', 'HEAD');
  const toolchain = execFileSync('rustc', ['-V'], { cwd: repo, encoding: 'utf8' }).trim();
  const record = recorder(fs.existsSync(out) ? JSON.parse(fs.readFileSync(out, 'utf8')) : null, head, toolchain);
  const memory = setInterval(() => record.sample(committedMiB()), 15_000);
  const save = () => fs.writeFileSync(out, JSON.stringify(record.data(), null, 2));
  const made = [];
  // The server it starts must not inherit a pipe, or the call would wait for the server to end.
  const sccache = (env, ...args) =>
    execFileSync('sccache', args, { env, encoding: 'utf8', stdio: args[0] === '--start-server' ? 'ignore' : 'pipe' });
  const stopServer = (env) => {
    try {
      sccache(env, '--stop-server');
    } catch {
      // No server of the measurement is running.
    }
  };
  const checkout = (name, values) => {
    const dir = path.join(root, `wt-${name}`);
    const target = path.join(root, `target-${name}`);
    fs.rmSync(target, { recursive: true, force: true });
    git(repo, 'worktree', 'add', '--quiet', '--detach', '--force', dir, head);
    made.push({ dir, target });
    const env = rowEnvironment(process.env, values, root);
    return { dir, env: Object.assign(env, { CARGO_TARGET_DIR: target, IMPERIUM_HOME: path.join(root, `home-${name}`) }) };
  };
  const remove = () => {
    for (const { dir, target } of made.splice(0)) {
      git(repo, 'worktree', 'remove', '--force', dir);
      fs.rmSync(target, { recursive: true, force: true });
    }
  };
  try {
    for (const [index, item] of plan().entries()) {
      if (only && item.group !== only) continue;
      record.replace(item.id);
      const { dir, env } = checkout(index, item.env);
      const cached = env.RUSTC_WRAPPER === 'sccache';
      if (cached) {
        const cache = path.join(root, `sccache-${index}`);
        Object.assign(env, { SCCACHE_DIR: cache, SCCACHE_SERVER_PORT: SCCACHE_PORT });
        stopServer(env);
        fs.rmSync(cache, { recursive: true, force: true });
        sccache(env, '--start-server');
        const seed = checkout(`${index}-seed`, item.env);
        const done = await step(item.seed, {
          cwd: seed.dir,
          env: { ...env, CARGO_TARGET_DIR: seed.env.CARGO_TARGET_DIR, IMPERIUM_HOME: seed.env.IMPERIUM_HOME },
        });
        if (!done.ok) throw new Error(`the sccache warm-up of "${item.id}" failed`);
        sccache(env, '--zero-stats');
      }
      for (const next of item.steps) {
        const edit = next.edit ?? next.revert;
        if (edit) {
          const file = path.join(dir, edit.file);
          fs.writeFileSync(file, applyEdit(fs.readFileSync(file, 'utf8'), edit, Boolean(next.revert), next.value));
        }
        if (next.ref) git(dir, 'checkout', '--quiet', '--detach', next.ref === 'HEAD' ? head : `${head}~1`);
        const done = await step(next.commands, { cwd: dir, env });
        if (next.measured) {
          record.add({
            id: item.id, ...done, commands: next.commands.map((c) => c.join(' ')), env: item.env, ...cacheState(env),
            ...(cached && {
              sccacheStats: sccache(env, '--show-stats'),
              warmup: `empty cache, then ${item.seed.map((c) => c.join(' ')).join('; ')} on the unedited commit in another worktree`,
            }),
          });
          save();
        }
      }
      if (cached) stopServer(env);
      remove();
    }
    if (!only || only === 'parallel') {
      for (const item of PARALLEL) {
        record.replace(item.id);
        const checkouts = Array.from({ length: item.checkouts }, (_, i) => checkout(`parallel-${i}`));
        const command = parallelCommand(item.jobs);
        for (const { dir, env } of checkouts) await step([command.concat('--no-run')], { cwd: dir, env });
        const started = Date.now();
        const runs = checkouts.flatMap(({ dir, env }) =>
          Array.from({ length: item.copies ?? 1 }, () => step([command], { cwd: dir, env })));
        const done = await Promise.all(runs);
        record.add({
          id: item.id, ok: done.every((d) => d.ok), agree: new Set(done.map((d) => d.ok)).size === 1,
          seconds: (Date.now() - started) / 1000, verdicts: done.map((d) => d.ok), commands: [command.join(' ')],
          ...cacheState(checkouts[0].env),
        });
        save();
        remove();
      }
    }
  } finally {
    clearInterval(memory);
    remove();
  }
}

export function table({ head, toolchain, peakCommittedMiB, results }) {
  const seconds = (value) => (value === null || value === undefined ? '' : value.toFixed(1));
  const rows = [...new Set(results.map((r) => r.id))].map((id) => {
    const of = results.filter((r) => r.id === id);
    const firsts = of.map((r) => r.firstResultSeconds).filter((v) => v !== null && v !== undefined);
    const last = of.at(-1);
    const cache = `wrapper ${last.wrapper ?? '?'}, incremental ${last.incremental ?? '?'}${last.sccacheStats ? `, ${cacheCounts(last.sccacheStats)}` : ''}`;
    return `| ${id} | ${of.length} | ${of.every((r) => r.ok) ? 'passed' : 'FAILED'} | ${firsts.length ? seconds(median(firsts)) : ''} | ${seconds(median(of.map((r) => r.seconds)))} | ${[...new Set(of.flatMap((r) => r.commands))].join('; ')} | ${cache} |`;
  });
  return [`Commit ${head}, ${toolchain}, peak committed memory ${peakCommittedMiB} MiB.`, '',
    '| Row | Runs | Verdict | First test result (s) | End (s, median) | Command | Cache state |', '| --- | --- | --- | --- | --- | --- | --- |',
    ...rows, '',
    ...results.filter((r) => r.sccacheStats).flatMap((r) => [`${r.id}: ${r.warmup}. sccache --show-stats:`, '',
      '```text', r.sccacheStats.trimEnd(), '```', '']), `Go rule: ${JSON.stringify(decide(results))}`].join('\n');
}

async function main([command, ...rest]) {
  const value = (name) => (rest.includes(name) ? rest[rest.indexOf(name) + 1] : undefined);
  if (command === 'list') {
    for (const c of plan()) console.log(`${c.group}: ${c.id}: ${c.steps.filter((s) => s.measured).length} timing(s)`);
    for (const p of PARALLEL) console.log(`parallel: ${p.id}: 1 timing(s)`);
  } else if (command === 'run' && value('--work') && value('--out')) {
    await run({ work: value('--work'), out: value('--out'), only: value('--only') });
  } else if (command === 'report' && rest[0]) {
    console.log(table(JSON.parse(fs.readFileSync(rest[0], 'utf8'))));
  } else {
    console.error('usage: measure-local-verify.mjs list | run --work <dir> --out <file> [--only <group>] | report <file>');
    process.exitCode = 2;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main(process.argv.slice(2));

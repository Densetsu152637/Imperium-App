// node --test scripts/ci/base-faults.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { avoided, baseFaults } from './base-faults.mjs';
import { diagnostics, isAncestor, jobLog, keyOf, options } from './run-history.mjs';

const clippy = (prefix, file, line) => [
  `${prefix}error: unnecessary closure used with \`bool::then\``,
  `${prefix}   --> ${file}:${line}:5`,
  `${prefix}    |`,
  `${prefix}${line} |         .then(|| value)`,
  `${prefix}    |          ^^^^`,
  `${prefix}    |`,
  `${prefix}    = help: for further information visit https://clippy.rust-lang.org/rust-1.101.0/index.html#unnecessary_lazy_evaluations`,
  `${prefix}help: use \`then_some\` instead`,
  `${prefix}${line} -         .then(|| value)`,
  '',
].join('\n');

test('a clippy diagnostic has one key on any runner and at any line', () => {
  const windows = diagnostics(clippy('rust (windows-latest)\tStep\t2026-12-25T09:34:10.39Z ', 'crates\\imperium-web\\src\\page.rs', 318));
  const linux = diagnostics(clippy('', 'crates/imperium-web/src/page.rs', 320));
  assert.equal(windows.length, 1);
  assert.equal(keyOf(windows[0]), keyOf(linux[0]));
  assert.deepEqual(windows[0], {
    check: 'clippy', code: 'unnecessary_lazy_evaluations', path: 'crates/imperium-web/src/page.rs', span: '.then(|| value)',
  });
});

test('failed tests are keyed by test program and name', () => {
  const log = [
    '     Running tests/version.rs (target/debug/deps/version-0123456789abcdef)',
    'failures:', '', '---- prints_it stdout ----', 'boom', '', 'failures:', '    prints_it', '',
    'test result: FAILED. 0 passed; 1 failed', '',
  ].join('\n');
  assert.deepEqual(diagnostics(log), [{ check: 'test', code: 'prints_it', path: 'tests/version.rs', span: '' }]);
});

const failure = (run, branch, sha, path = 'a.rs', span = 'x') => ({
  run, branch, sha, started: `2026-12-25T0${run}:00:00Z`, check: 'clippy', code: 'c', key: `clippy | c | ${path} | ${span}`,
});

test('a key on two unrelated branches is a base fault', () => {
  const faults = baseFaults([failure(1, 'node/a', 's1'), failure(2, 'node/b', 's2'), failure(3, 'node/c', 's3', 'b.rs')]);
  assert.equal(faults.length, 1);
  assert.deepEqual(faults[0].branches, ['node/a', 'node/b', 'node/c']);
  assert.equal(faults[0].keys.length, 2);
});

test('one branch, stacked branches, base branches and two different places are not', () => {
  assert.deepEqual(baseFaults([failure(1, 'node/a', 's1'), failure(2, 'node/a', 's2')]), []);
  assert.deepEqual(baseFaults([failure(1, 'node/a', 's1'), failure(2, 'node/b', 's2')], (a, b) => a === 's1' && b === 's2'), []);
  assert.deepEqual(baseFaults([failure(1, 'node/a', 's1'), failure(2, 'experimental', 's2')]), []);
  assert.deepEqual(baseFaults([failure(1, 'node/a', 's1'), failure(2, 'node/b', 's2', 'b.rs')]), []);
});

test('avoidable runs started after the fix was merged, lack it and are not the base', () => {
  const [fault] = baseFaults([failure(1, 'node/a', 's1'), failure(2, 'node/b', 's2'), failure(3, 'node/c', 's3'), failure(4, 'experimental', 's4')]);
  const times = { green: '2026-12-25T01:30:00Z', merged: '2026-12-25T02:30:00Z' };
  assert.deepEqual(avoided(fault, times, (sha) => sha === 's2'), { runs: 4, afterGreen: 3, ifMergedAtGreen: 1, avoidable: 1 });
  assert.equal(avoided(fault, { ...times, merged: '2026-12-25T09:00:00Z' }, () => false).avoidable, 0);
});

test('a commit this clone lacks is fetched, and then an error, never "not an ancestor"', () => {
  const calls = [];
  const git = (...args) => {
    calls.push(args.join(' '));
    return args[0] === 'merge-base' ? { status: 128 } : { status: args[2]?.startsWith('gone') ? 1 : 0 };
  };
  assert.throws(() => isAncestor('here', 'gone', git), /gone is not in this clone/);
  assert.ok(calls.includes('fetch --quiet origin gone'));
  assert.ok(!calls.includes('fetch --quiet origin here'));
  // Real git answers 128 for an unknown commit.
  const real = (...args) => (args[0] === 'fetch' ? { status: 1 } : spawnSync('git', args, { encoding: 'utf8' }));
  assert.throws(() => isAncestor('HEAD', '0123456789012345678901234567890123456789', real), /is not in this clone/);
  assert.equal(isAncestor('HEAD', 'HEAD', real), true);
});

test('only a log that was read is cached', () => {
  const cache = fs.mkdtempSync(path.join(os.tmpdir(), 'joblog-'));
  const fails = (stderr) => () => { throw Object.assign(new Error('gh'), { stderr }); };
  const of = (read) => jobLog({ repo: 'o/r', job: 7, cache, read });
  try {
    assert.equal(of(fails('HTTP 403: rate limit exceeded')), null);
    assert.equal(of(fails('failed to get run log: log not found')), '');
    assert.equal(of(() => ''), '');
    assert.deepEqual(fs.readdirSync(cache), []);
    fs.writeFileSync(path.join(cache, 'log-7.txt'), '');
    assert.equal(of(() => 'text'), 'text');
    assert.equal(of(fails('offline')), 'text');
  } finally {
    fs.rmSync(cache, { recursive: true, force: true });
  }
});

test('options take values and flags', () => {
  assert.deepEqual(options(['--since', '2026-12-01', '--open', '--json']), { since: '2026-12-01', open: true, json: true });
});

test('colours printed by gh in caret notation are stripped', () => {
  const coloured = clippy('', 'a.rs', 3).replace('error:', '^[[1m^[[91merror^[[0m:').replace('-->', '^[[96m--> ^[[0m');
  assert.equal(diagnostics(coloured)[0]?.code, 'unnecessary_lazy_evaluations');
});

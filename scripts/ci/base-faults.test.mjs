// node --test scripts/ci/base-faults.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import { avoided, baseFaults } from './base-faults.mjs';
import { diagnostics, keyOf, options } from './run-history.mjs';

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

test('avoidable runs started after the fix was green and lack it', () => {
  const [fault] = baseFaults([failure(1, 'node/a', 's1'), failure(2, 'node/b', 's2'), failure(3, 'node/c', 's3')]);
  assert.deepEqual(avoided(fault, '2026-12-25T01:30:00Z', (sha) => sha === 's3'), { runs: 3, afterFix: 2, avoidable: 1 });
});

test('options take values and flags', () => {
  assert.deepEqual(options(['--since', '2026-12-01', '--open', '--json']), { since: '2026-12-01', open: true, json: true });
});

test('colours printed by gh in caret notation are stripped', () => {
  const coloured = clippy('', 'a.rs', 3).replace('error:', '^[[1m^[[91merror^[[0m:').replace('-->', '^[[96m--> ^[[0m');
  assert.equal(diagnostics(coloured)[0]?.code, 'unnecessary_lazy_evaluations');
});

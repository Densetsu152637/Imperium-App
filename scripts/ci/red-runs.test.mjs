// node --test scripts/ci/red-runs.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import { classifyJob, landedTrains, report, reproducible, runClass, windowsLeg } from './red-runs.mjs';
import { keyOf } from './run-history.mjs';

const job = (name, conclusion, steps = [{ name: 'Run bash scripts/check-rust.sh', conclusion: 'failure' }]) => ({ name, conclusion, steps });

test('a job has one class', () => {
  const timeout = ['The job running on runner X has exceeded the maximum execution time of 70 minutes.'];
  assert.equal(classifyJob(job('rust (macos-latest)', 'cancelled'), { notes: timeout }), 'timed-out or cancelled leg');
  assert.equal(classifyJob(job('rust', 'failure'), { notes: ['The runner has received a shutdown signal.'] }), 'infrastructure');
  assert.equal(classifyJob(job('rust', 'failure', [{ name: 'Run actions/checkout@abc', conclusion: 'failure' }])), 'infrastructure');
  assert.equal(classifyJob(job('rust', 'failure'), { passed: true }), 'flake');
  assert.equal(classifyJob(job('rust', 'failure')), 'candidate');
  assert.equal(classifyJob(job('rust', 'cancelled', [])), null);
});

test('a run takes the class that needs the most work', () => {
  assert.equal(runClass(['timed-out or cancelled leg', 'candidate']), 'candidate');
  assert.equal(runClass(['infrastructure', 'timed-out or cancelled leg']), 'infrastructure');
  assert.equal(runClass([]), null);
});

test('what reproduces on a Windows computer', () => {
  const failing = { check: 'test', code: 't', path: 'tests/a.rs', span: '' };
  const check = (name, failures = [failing], cls = 'candidate') => ({ name, cls, failures });
  const windows = new Set([keyOf(failing)]);
  const yes = (job, keys = windows, passed = false) => reproducible(job, keys, passed).yes;
  assert.equal(yes(check('rust (windows-latest)')), true);
  assert.equal(yes(check('rust (ubuntu-22.04)')), true);
  assert.equal(yes(check('limits (ubuntu-22.04)')), true);
  assert.equal(yes(check('web-e2e (3)', [])), true);
  assert.equal(yes(check('lint', [])), true);
  assert.equal(yes(check('rust (macos-latest)')), false);
  assert.equal(yes(check('lint', [{ ...failing, path: 'src/linux.rs' }])), false);
  assert.equal(yes(check('presence-e2e / presence e2e (linux)', [])), false);
  assert.equal(yes(check('server image (amd64)'), new Set()), false);
  assert.equal(yes(check('rust (ubuntu-22.04)'), new Set(), true), false);
  assert.equal(yes(check('rust (ubuntu-22.04)'), new Set()), null);
  assert.equal(yes(check('rust (ubuntu-22.04)', []), windows, true), null);
  assert.equal(yes(check('harnesses', [])), null);
  assert.equal(yes(check('rust (windows-latest)', [], 'timed-out or cancelled leg')), false);
  assert.equal(windowsLeg('limits (ubuntu-22.04)'), 'limits (windows-latest)');
  assert.equal(windowsLeg('lint'), 'lint');
});

test('an unknown check counts in the upper bound only', () => {
  const row = (yes) => ({ id: 1, day: 'd', branch: 'b', cls: 'candidate', checks: [{ name: 'harnesses', failures: [], repro: { yes, why: 'w' } }] });
  const text = report({ runs: [], rows: [row(null), row(true), row(false)], superseded: 0, unread: 2 }, 0, false);
  assert.match(text, /computer: 1\/3 \(33%\); counting unknown checks as reproducing \(upper bound\): 2\/3 \(67%\)/);
  assert.match(text, /could not be read \(their failures count as none parsed\): 2\./);
  assert.match(text, /harnesses: unknown \(w\)/);
});

test('web-e2e is also counted as not shown to reproduce', () => {
  const row = (name) => ({ id: 1, day: 'd', branch: 'b', cls: 'candidate', checks: [{ name, failures: [], repro: { yes: true, why: 'w' } }] });
  const text = report({ runs: [], rows: [row('web-e2e (3)'), row('lint')], superseded: 0 }, 0, false);
  assert.match(text, /without taking web-e2e to reproduce: 1\/2 \(50%\)\./);
});

test('the report counts runs, landed trains and reproducible reds', () => {
  const runs = [
    { event: 'push', head_branch: 'train/a', head_sha: '1' },
    { event: 'push', head_branch: 'train/x-release-0.2.1', head_sha: '2' },
  ];
  assert.equal(landedTrains(runs, ['release/0.2.1'], () => true), 2);
  const rows = [{
    id: 1, day: '2026-12-02', branch: 'train/a', cls: 'candidate',
    checks: [{ name: 'lint', cls: 'candidate', failures: [], repro: { yes: true, why: 'w' } }],
  }];
  const text = report({ runs, rows, superseded: 1 }, 2, true);
  assert.match(text, /failed: 1; .*not counted\): 1\./);
  assert.match(text, /per landed train: 1\.0\./);
  assert.match(text, /reproduces on the Windows computer: 1\/1 \(100%\); .*\(upper bound\): 1\/1 \(100%\)/);
  assert.match(text, /\| 2026-12-02 \| 1 \| train\/a \| candidate \| lint: yes \(w\) \|/);
});

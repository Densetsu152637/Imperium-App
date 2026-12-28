// node --test scripts/ci/red-runs.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import { classifyJob, landedTrains, report, reproducible, runClass } from './red-runs.mjs';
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
  assert.equal(reproducible(check('rust (windows-latest)'), windows).yes, true);
  assert.equal(reproducible(check('rust (ubuntu-22.04)'), windows).yes, true);
  assert.equal(reproducible(check('rust (ubuntu-22.04)'), new Set()).yes, false);
  assert.equal(reproducible(check('rust (macos-latest)'), windows).yes, false);
  assert.equal(reproducible(check('lint', []), windows).yes, true);
  assert.equal(reproducible(check('lint', [{ ...failing, path: 'src/linux.rs' }]), windows).yes, false);
  assert.equal(reproducible(check('limits (ubuntu-22.04)'), windows).yes, false);
  assert.equal(reproducible(check('rust (windows-latest)', [], 'timed-out or cancelled leg'), windows).yes, false);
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
  assert.match(text, /reproduced on the Windows computer \(upper bound\): 1\/1 \(100%\)/);
  assert.match(text, /\| 2026-12-02 \| 1 \| train\/a \| candidate \| lint: yes \(w\) \|/);
});

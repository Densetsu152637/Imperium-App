// node --test scripts/measure-local-verify.test.mjs   (times nothing and builds nothing)
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { applyEdit, cacheState, decide, plan, recorder, rowEnvironment, table } from './measure-local-verify.mjs';

test('the edits still find their lines, and revert to the same file', () => {
  const root = fileURLToPath(new URL('..', import.meta.url));
  for (const edit of plan().flatMap((c) => c.steps).map((s) => s.edit).filter(Boolean)) {
    const text = fs.readFileSync(`${root}/${edit.file}`, 'utf8').replace(/\r\n/g, '\n');
    const edited = applyEdit(text, edit);
    assert.notEqual(edited, text);
    assert.equal(applyEdit(edited, edit, true), text);
  }
});

test('only the sccache cases run a compiler wrapper, whatever the computer is set to', () => {
  const computer = { RUSTC_WRAPPER: 'sccache' };
  for (const item of plan()) {
    const env = rowEnvironment(computer, item.env, 'w');
    assert.equal(env.RUSTC_WRAPPER, item.id.includes('sccache') ? 'sccache' : '', item.id);
    assert.equal(Boolean(item.seed), item.id.includes('sccache'), item.id);
  }
  // The parallel cases have no values of their own.
  assert.deepEqual(cacheState(rowEnvironment(computer)), { wrapper: 'none', incremental: 'cargo default' });
});

test('the five one-line edits compile five different texts', () => {
  const root = fileURLToPath(new URL('..', import.meta.url));
  for (const item of plan().filter((c) => c.id.startsWith('one-line edit'))) {
    const edits = item.steps.filter((s) => s.measured);
    let text = fs.readFileSync(`${root}/${edits[0].edit.file}`, 'utf8').replace(/\r\n/g, '\n');
    const texts = new Set([text]);
    for (const { edit, value } of edits) {
      text = applyEdit(text, edit, false, value);
      texts.add(text);
    }
    assert.equal(texts.size, 6);
  }
});

test('the table names each row\'s cache state', () => {
  const stats = 'Cache hits                       12\nCache misses                      3\n';
  const text = table({ head: 'h', toolchain: 't', peakCommittedMiB: 1, results: [
    { ...row('a', 1), wrapper: 'sccache', incremental: '0', sccacheStats: stats, warmup: 'empty cache' },
  ] });
  assert.match(text, /\| wrapper sccache, incremental 0, 12 hits, 3 misses \|/);
  assert.match(text, /a: empty cache\. sccache --show-stats:/);
});

test('the plan times twenty checks and both crates both ways', () => {
  const measured = (group) => plan().filter((c) => c.group === group).flatMap((c) => c.steps).filter((s) => s.measured).length;
  assert.equal(measured('incremental'), 20);
  assert.equal(measured('edit'), 4);
});

const row = (id, seconds, firstResultSeconds = null) => ({ id, ok: true, seconds, firstResultSeconds, commands: ['c'] });
const rows = (warm, fullWarm) => [
  row('imperium-core fresh worktree with sccache', 900, 400), row('imperium-core warm checkout', 300, warm),
  row('check-rust.sh fresh', 1800), row('check-rust.sh warm', fullWarm),
];

test('the go rule needs both the targeted and the full gain', () => {
  assert.equal(decide(rows(170, 1500)).pool, true);
  assert.equal(decide(rows(190, 1500)).pool, false);
  assert.equal(decide(rows(170, 1700)).pool, false);
  assert.equal(decide(rows(170, 1500).slice(1)).decided, false);
  assert.match(table({ head: 'h', toolchain: 't', peakCommittedMiB: 1, results: rows(170, 1500) }), /Go rule: .*"pool":true/);
});

test('a case run again replaces its rows and keeps the higher peak', () => {
  const first = recorder(null, 'h', 't');
  first.add(row('imperium-core warm checkout', 100, 170));
  first.add(row('check-rust.sh fresh', 1800));
  first.sample('9000');
  const second = recorder(first.data(), 'h', 't');
  second.replace('imperium-core warm checkout');
  second.add(row('imperium-core warm checkout', 500, 390));
  second.sample('100');
  const { results, peakCommittedMiB } = second.data();
  assert.deepEqual(results.map((r) => [r.id, r.seconds]), [['check-rust.sh fresh', 1800], ['imperium-core warm checkout', 500]]);
  assert.equal(peakCommittedMiB, 9000);
});

test('timings of another commit or toolchain are not mixed in', () => {
  const data = recorder(null, 'h', 't').data();
  assert.throws(() => recorder(data, 'h2', 't'), /use another file/);
  assert.throws(() => recorder(data, 'h', 't2'), /use another file/);
});

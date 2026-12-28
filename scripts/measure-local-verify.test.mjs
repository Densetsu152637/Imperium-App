// node --test scripts/measure-local-verify.test.mjs   (times nothing and builds nothing)
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { applyEdit, decide, plan, table } from './measure-local-verify.mjs';

test('the edits still find their lines, and revert to the same file', () => {
  const root = fileURLToPath(new URL('..', import.meta.url));
  for (const edit of plan().flatMap((c) => c.steps).map((s) => s.edit).filter(Boolean)) {
    const text = fs.readFileSync(`${root}/${edit.file}`, 'utf8').replace(/\r\n/g, '\n');
    const edited = applyEdit(text, edit);
    assert.notEqual(edited, text);
    assert.equal(applyEdit(edited, edit, true), text);
  }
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

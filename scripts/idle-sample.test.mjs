// node --test scripts/idle-sample.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import { busyCores, HEADER, summarise } from './idle-sample.mjs';

const hour = (day, at, busy, minutes = 60) => Array.from({ length: minutes }, (_, minute) =>
  `2026-12-${String(day).padStart(2, '0')}T${String(at).padStart(2, '0')}:${String(minute).padStart(2, '0')}\t24\t${busy}\t1000\t0\t0`);
const week = (make) => [HEADER, ...Array.from({ length: 7 }, (_, day) => make(day + 1)).flat()];

test('busy cores are the share of each core that was not idle', () => {
  assert.equal(busyCores([{ idle: 0, total: 0 }, { idle: 0, total: 0 }], [{ idle: 25, total: 100 }, { idle: 100, total: 100 }]), 0.75);
});

test('four idle hours on the median day of a week add the class', () => {
  const report = summarise(week((day) => [1, 2, 3, 4].flatMap((at) => hour(day, at, 12))));
  assert.equal(report.median, 4);
  assert.equal(report.decision, 'add');
  assert.equal(report.byHour[1].idleCores, 12);
  assert.equal(report.byHour[1].idleCoreHours, 12);
});

test('busy hours and thinly sampled hours do not count', () => {
  const report = summarise(week((day) => [...hour(day, 1, 12), ...hour(day, 2, 12.5), ...hour(day, 3, 0, 44), ...hour(day, 4, 0)]));
  assert.equal(report.median, 2);
  assert.equal(report.decision, 'do not add');
});

test('less than a week decides nothing', () => {
  assert.match(summarise([HEADER, ...hour(1, 1, 0)]).decision, /^not decided/);
});

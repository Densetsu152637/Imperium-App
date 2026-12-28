#!/usr/bin/env node
// Samples how much of this computer is idle, to decide whether a background verification class is
// worth adding (docs/11, "Idle capacity"). Needs no build and writes only the file it is given.
//   node scripts/idle-sample.mjs sample --out <file.tsv> [--days 7]   one line a minute, appended
//   node scripts/idle-sample.mjs report <file.tsv>                    by hour of day, and the rule
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import { pathToFileURL } from 'node:url';

// The rule, fixed on 28 December 2026 before the first sample: the background class is added only
// if at least HOURS hours of a day have IDLE_CORES or more idle cores (on the median sampled day of
// a week or more). An hour with fewer than MINUTES samples does not count.
export const RULE = { idleCores: 12, hours: 4, days: 7, minutes: 45 };

const cpuTimes = () => os.cpus().map(({ times }) => ({
  idle: times.idle,
  total: times.user + times.nice + times.sys + times.idle + times.irq,
}));

export const busyCores = (before, after) => after.reduce((sum, core, i) => {
  const total = core.total - before[i].total;
  return sum + (total > 0 ? 1 - (core.idle - before[i].idle) / total : 0);
}, 0);

const run = (program, args) => {
  try {
    return execFileSync(program, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true }).trim();
  } catch {
    return '';
  }
};

// Committed memory in MiB; empty where the system does not say.
export function committedMiB() {
  if (process.platform === 'linux') {
    const kib = fs.readFileSync('/proc/meminfo', 'utf8').match(/^Committed_AS:\s+(\d+)/m);
    return kib ? Math.round(Number(kib[1]) / 1024) : '';
  }
  if (process.platform !== 'win32') return '';
  const bytes = run('powershell', ['-NoProfile', '-Command', '(Get-CimInstance Win32_PerfRawData_PerfOS_Memory).CommittedBytes']);
  return bytes ? Math.round(Number(bytes) / 1048576) : '';
}

// Use of the first NVIDIA GPU: [percent, MiB]; empty without nvidia-smi.
function gpu() {
  const line = run('nvidia-smi', ['--query-gpu=utilization.gpu,memory.used', '--format=csv,noheader,nounits']).split('\n')[0];
  return line ? line.split(',').map((value) => value.trim()) : ['', ''];
}

const local = (date) => {
  const pad = (n) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
};

export const HEADER = 'time\tcores\tbusy_cores\tcommitted_mib\tgpu_percent\tgpu_mib';

// Rows are lines of the sample file. A minute with no sample (the computer off or asleep) is not
// idle capacity.
export function summarise(lines) {
  const rows = lines.filter((line) => /^\d{4}-/.test(line)).map((line) => {
    const [time, cores, busy] = line.split('\t');
    return { day: time.slice(0, 10), hour: Number(time.slice(11, 13)), idle: Number(cores) - Number(busy) };
  });
  const hours = new Map();
  for (const row of rows) {
    const key = `${row.day} ${row.hour}`;
    if (!hours.has(key)) hours.set(key, { day: row.day, hour: row.hour, idle: [] });
    hours.get(key).idle.push(row.idle);
  }
  const mean = (list) => (list.length ? list.reduce((a, b) => a + b, 0) / list.length : 0);
  const days = [...new Set(rows.map((r) => r.day))].sort();
  const byHour = Array.from({ length: 24 }, (_, hour) => {
    const at = [...hours.values()].filter((h) => h.hour === hour);
    return {
      hour,
      idleCores: mean(at.flatMap((h) => h.idle)),
      // Idle core-hours of this hour of day, per sampled day.
      idleCoreHours: days.length ? at.reduce((sum, h) => sum + h.idle.reduce((a, b) => a + b, 0) / 60, 0) / days.length : 0,
    };
  });
  const qualifying = days.map((day) => [...hours.values()].filter(
    (h) => h.day === day && h.idle.length >= RULE.minutes && mean(h.idle) >= RULE.idleCores).length);
  const sorted = [...qualifying].sort((a, b) => a - b);
  const median = sorted.length ? (sorted[(sorted.length - 1) >> 1] + sorted[sorted.length >> 1]) / 2 : 0;
  return {
    days: days.length,
    samples: rows.length,
    byHour,
    median,
    decision: days.length < RULE.days ? 'not decided: fewer than a week of days' : median >= RULE.hours ? 'add' : 'do not add',
  };
}

async function sample(out, days) {
  if (!fs.existsSync(out)) fs.writeFileSync(out, `${HEADER}\n`);
  const end = Date.now() + days * 86_400_000;
  let before = cpuTimes();
  while (Date.now() < end) {
    await new Promise((resolve) => setTimeout(resolve, 60_000));
    const after = cpuTimes();
    const row = [local(new Date()), after.length, busyCores(before, after).toFixed(2), committedMiB(), ...gpu()];
    before = after;
    fs.appendFileSync(out, `${row.join('\t')}\n`);
  }
}

async function main([command, ...rest]) {
  const value = (name) => (rest.includes(name) ? rest[rest.indexOf(name) + 1] : undefined);
  if (command === 'sample' && value('--out')) return sample(value('--out'), Number(value('--days') ?? 8));
  if (command === 'report' && rest[0]) {
    const report = summarise(fs.readFileSync(rest[0], 'utf8').split('\n'));
    console.log(`${report.samples} samples over ${report.days} day(s).\n\n| Hour | Mean idle cores | Idle core-hours a day |\n| --- | --- | --- |`);
    for (const h of report.byHour) console.log(`| ${h.hour} | ${h.idleCores.toFixed(1)} | ${h.idleCoreHours.toFixed(1)} |`);
    console.log(`\nHours a day with ${RULE.idleCores} or more idle cores (median day): ${report.median}. Background class: ${report.decision}.`);
    return undefined;
  }
  console.error('usage: idle-sample.mjs sample --out <file> [--days n] | report <file>');
  process.exitCode = 2;
  return undefined;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main(process.argv.slice(2));

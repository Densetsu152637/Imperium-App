import { renderBacklog } from './backlog-report.mjs';
import { POOL_MAX_AGE_MS, POOL_PROPOSALS } from './pool-shape.mjs';
import { sectionOf, SOURCE_LABELS } from './records.mjs';
import { loadSnapshot } from './snapshot.mjs';

const SEC = 1000;
const MIN = 60 * SEC;

function ageOf(at, now) {
  return at > now ? 'clock ahead' : Math.floor((now - at) / SEC) + 's old';
}

function formatGoal({ id, verdict, checks }) {
  return [id + ' ' + verdict, ...checks.map((check) => {
    return check.pass === null ? check.id + ' not run' : check.id + ' ' + check.pass + ' at ' + new Date(check.at).toISOString();
  })];
}

function formatPulls({ repo, rows }) {
  return [repo + ' open pulls ' + rows.length, ...rows.map((row) => {
    return '#' + row.number + ' CI ' + row.ci + ' | draft ' + row.draft + ' | mergeability ' + row.mergeable.toLowerCase();
  }), 'Failed-job signature classification unknown'];
}

function formatRunCount({ repo, rows, queue }) {
  const partial = queue?.limited || queue?.invalid || queue?.incomplete;
  return [repo + ' ' + (partial ? (rows ? 'at least ' + rows : 'unknown') : rows)];
}

function formatLeaves(rows) {
  return rows.map((row) => row.id + ' ' + row.status + (row.open === null ? '' : ' | open checks ' + row.open));
}

function formatClaude(rows, at) {
  return rows.map((row) => row.id + ' | transcript ' + (row.at === null ? 'unknown' : ageOf(row.at, at) + ' at observation'));
}

function formatImperium(rows, at) {
  return rows.map((row) => {
    const lastTurn = row.at === null ? 'unknown' : ageOf(row.at, at) + ' at observation';
    return row.id + ' ' + row.status + ' | last turn ' + lastTurn + ' | pending permissions ' + (row.pendingPermissions ?? 'unknown');
  });
}

function formatPool({ revision, host, free, offers, followUps }) {
  return [
    host + (free === null ? ' | no task cap reported' : ' | free slots ' + free) + ' | plan revision ' + revision,
    ...offers.map(({ kind, node, profile, model, reason }) => kind === 'dispatch'
      ? 'dispatch ' + node + ' as ' + profile + ', ' + model + ' (advisory)'
      : 'propose ' + node + ': ' + POOL_PROPOSALS[reason]),
    ...followUps.map(({ node, reason, worker }) => worker === null
      ? 'propose ' + node + ': ' + POOL_PROPOSALS[reason]
      : 'existing assignment ' + node + ': ' + POOL_PROPOSALS[reason] + ' (' + worker + ')'),
    ...(offers.length || followUps.length ? ['Root verifies current eligibility, reservations and plan revision before acting.'] : []),
  ];
}

const FORMATTERS = {
  pool: formatPool,
  goal: formatGoal,
  pulls: formatPulls,
  queued: formatRunCount,
  inProgress: formatRunCount,
  leaves: formatLeaves,
  claude: formatClaude,
  claudeLive: (ids) => ['Live IDs ' + ids.length, ...ids],
  imperium: formatImperium,
  leases: (rows) => rows.map((row) => row.status + ' | ' + row.resources.join(', ')),
  waiters: (rows) => rows.map((resources) => resources.join(', ')),
};

function showSection(key, label, source, now, stale) {
  const heading = label + ' (' + ageOf(source.at, now) + ')';
  if (source.reason) return [heading + ': unknown: ' + source.reason];
  if (key === 'pool' && (stale || source.at > now || now - source.at > POOL_MAX_AGE_MS)) {
    return [heading + ': unknown: stale pool evidence'];
  }
  const lines = FORMATTERS[key](source.value, source.at);
  if (!lines.length) return [heading + ': none observed'];
  return [heading, ...lines.map((line) => '  ' + line)];
}

function silentReport(snapshot) {
  const { sources, silentAfterMin } = snapshot;
  const elapsed = silentAfterMin * MIN;
  const live = sectionOf(snapshot, 'claudeLive');
  const transcriptTimes = new Map((sources.claude.value ?? []).filter(({ at }) => at !== null).map(({ id, at }) => [id, at]));
  const liveIds = live.value ?? [];
  const silentClaude = liveIds.filter((id) => {
    const lastWrite = transcriptTimes.get(id);
    return lastWrite !== undefined && live.at - lastWrite >= elapsed;
  });
  const imperium = (sources.imperium.value ?? []).filter((row) => row.status === 'working');
  const silentImperium = imperium.filter((row) => row.at !== null && sources.imperium.at - row.at >= elapsed);
  const silent = [
    ...silentClaude.map((id) => '  Claude ' + id),
    ...silentImperium.map(({ id }) => '  Imperium ' + id),
  ];
  const partial = live.reason || liveIds.some((id) => !transcriptTimes.has(id)) ||
    sources.imperium.reason || imperium.some((row) => row.at === null);
  const heading = 'Silent workers at observation (' + silentAfterMin + 'm threshold): ';
  const count = partial && !silent.length ? 'unknown: incomplete liveness data'
    : silent.length + (partial ? ' observed (partial)' : ' observed');
  const candidates = live.reason
    ? [...transcriptTimes].filter(([, at]) => sources.claude.at - at >= elapsed).map(([id]) => '  Claude ' + id)
    : [];
  const candidateSection = candidates.length
    ? ['Old Claude transcript candidates (liveness unknown): ' + candidates.length, ...candidates]
    : [];
  return [heading + count, ...silent, ...candidateSection];
}

/** Render the requested session's saved facts without consulting observation sources. */
export function report(input, now = Date.now()) {
  const loaded = loadSnapshot(input);
  if (!loaded.ok) return { code: 1, out: 'Pursue check-in snapshot: unknown: ' + loaded.error };
  const snapshot = loaded.value;
  const stale = snapshot.at > now || now - snapshot.at > input.maxAgeSec * SEC;
  const title = 'Pursue check-in ' + input.session + ' | snapshot ' + ageOf(snapshot.at, now) + (stale ? ' | stale' : '');
  const observed = Object.entries(SOURCE_LABELS).flatMap(([key, label]) => showSection(key, label, sectionOf(snapshot, key), now, stale));
  const backlog = renderBacklog(snapshot, now, input.maxAgeSec * SEC);
  return { code: 0, out: [title, ...observed, ...backlog, ...silentReport(snapshot)].join('\n') };
}

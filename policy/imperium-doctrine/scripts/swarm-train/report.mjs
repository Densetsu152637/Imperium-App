// The record of a run for people: per forest and critic start, end and findings, how many findings were real, the red
// causes of every join and the number of remote runs. Built from the markers alone; written beside them. States and marks
// use the words of the plan tool; a mark made on an older commit counts as none.
import { exemptList } from './named-tests.mjs';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { askedPaths, ASK_LIMIT } from './ask-path.mjs';
import { blocksOf, remarksOf, wordsOf } from './plan-kinds.mjs';
import { criticKey, findingsOf, joinedForests, securityOf } from './security.mjs';
import { readEvents, readKind, sameCommit, slug, writeJson } from './state.mjs';
import { isTested } from './status.mjs';

export function report(state) {
  const events = readEvents(state);
  const at = (kind, id, pick = 'at') => {
    const found = events.filter((event) => event.kind === kind && event.id === id).map((event) => event.at).sort();
    return (pick === 'last' ? found.at(-1) : found[0]) || null;
  };
  const fixed = new Set(readKind(state, 'fixed').map((entry) => slug(entry.id)));
  const verdicts = new Map(readKind(state, 'verdict').map((entry) => [slug(entry.id), entry.verdict]));
  const count = (marker, key) => {
    const ids = findingsOf(marker, key).map((x) => slug(x.id));
    const refuted = ids.filter((id) => verdicts.get(id) === 'refuted').length;
    const real = ids.filter((id) => fixed.has(id) || verdicts.get(id) === 'real').length;
    return { findings: ids.length, real, refuted, undecided: ids.length - real - refuted };
  };
  const reviews = readKind(state, 'review');
  const before = readKind(state, 'review-before');
  const countAll = (id) => [...before, ...reviews].filter((entry) => entry.id === id).map((entry) => count(entry, criticKey(entry)))
    .reduce((sum, x) => Object.fromEntries(Object.keys(sum).map((key) => [key, sum[key] + x[key]])), { findings: 0, real: 0, refuted: 0, undecided: 0 });
  const built = readKind(state, 'built');
  const joined = readKind(state, 'join').sort((x, y) => (x.at < y.at ? -1 : 1));
  // Each repository of a train has joins of its own.
  const lastOf = (id) => {
    const repo = joined.find((entry) => entry.merged?.includes(id))?.repo;
    return joined.filter((entry) => !repo || entry.repo === repo).at(-1);
  };
  const unprovenIn = (last) => [...new Set(joined.filter((entry) => entry.repo === last?.repo).flatMap((entry) => entry.unproven || []))].filter((name) => !last.ran?.includes(name));
  const inTrain = joinedForests(state, joined);
  const isIn = (id) => inTrain.has(id);
  const { secure, areaOf, covers, openAudits } = securityOf(state);
  const planned = readKind(state, 'planned');
  const stateOf = (id, mark) => {
    const ended = events.filter((event) => event.kind === 'ended' && event.id === id).at(-1);
    return isIn(id) ? 'merged' : mark ? 'built' : ended?.state || 'building';
  };
  const marksOf = (id, mark, review, counted) => {
    // A finding that a verifier called real is open until it is fixed.
    const open = counted.undecided + (review ? findingsOf(review, criticKey(review)) : []).filter((x) => verdicts.get(slug(x.id)) === 'real' && !fixed.has(slug(x.id))).length;
    const reading = !review && events.some((event) => event.kind === 'reading' && event.id === id);
    const merged = isIn(id);
    const last = lastOf(id);
    const skipped = unprovenIn(last);
    const names = (x) => !x.forests?.length || x.forests.includes(id);
    return {
      critic: reading ? 'running' : !review || !sameCommit(review.sha, mark?.sha) || review.coveredAll === false || review.moreFindings ? 'none' : open ? 'open findings' : 'clean',
      tests: !merged || !last || !isTested(last) ? 'none' : last.compiles === false || (last.failures || []).some(names) ? 'red' : skipped.length ? 'skipped' : 'green',
      ...(merged && skipped.length ? { testsWhy: `not run on this computer: ${skipped.join(', ')}` } : {}),
      security: mark && !secure.has(id) ? 'not needed' : merged && last && covers(last.sha)(areaOf(id)) && !openAudits.length ? 'clean' : 'open',
    };
  };
  const ids = [...new Set([...readKind(state, 'started').map((entry) => entry.id), ...built.map((entry) => entry.id)])];
  const forests = ids.filter((id) => !/^repair-/.test(id)).map((id) => {
    const review = reviews.find((entry) => entry.id === id);
    const mark = built.find((entry) => entry.id === id);
    const counted = countAll(id);
    return { id, state: stateOf(id, mark), marks: marksOf(id, mark, review, counted), start: at('started', id), end: at('built', id, 'last'), runner: mark?.runner || null,
      critic: { start: at('reading', id), end: at('review', id, 'last'), ...counted } };
  });
  for (const id of new Set(planned.filter((entry) => entry.verdict === 'findings').map((entry) => entry.forest))) {
    if (!forests.some((f) => f.id === id)) forests.push({ id, state: 'blocked', because: planned.filter((entry) => entry.forest === id && entry.verdict === 'findings').map((entry) => `${entry.id}: ${blocksOf(entry).map(wordsOf).join('; ')}`).join('; '), marks: { critic: 'none', tests: 'none', security: 'open' }, start: null, end: null, runner: null, critic: { start: null, end: null, findings: 0, real: 0, refuted: 0, undecided: 0 } });
  }
  const late = readKind(state, 'finding').map((entry) => ({ id: entry.id, end: entry.at, ...count(entry, entry.id) }));
  const joins = joined.map((entry) => {
    const causes = {};
    for (const x of entry.failures || []) causes[x.cause] = (causes[x.cause] || 0) + 1;
    return { id: entry.id, end: entry.at, head: entry.sha, merged: entry.merged || [], compiles: entry.compiles !== false, ran: entry.ran || [], unproven: entry.unproven || [], failures: (entry.failures || []).length, causes };
  });
  const remarks = remarksOf(state);
  const planReview = { passed: planned.filter((entry) => entry.verdict === 'pass').length, waived: planned.filter((entry) => entry.verdict === 'waived').map(({ id, words, reason, findings }) => ({ node: id, words, reason, findings: (findings || []).map(wordsOf) })),
    remarks: { count: remarks.length, unanswered: remarks.filter((x) => !x.answer).length, forests: [...Map.groupBy(remarks, (x) => x.forest)].map(([forest, list]) => ({ forest, remarks: list.map(({ id, text, answer }) => ({ id, text, answer })) })) } };
  const asked = askedPaths(state);
  const exempt = exemptList(readKind(state, 'exempt'));
  const value = { forests, planReview, askedPaths: asked, ...(exempt.length ? { exempt } : {}), late, joins, remoteRuns: readKind(state, 'remote').length };
  writeJson(join(state, 'report.json'), value);
  const sum = (key) => [...forests.map((f) => f.critic), ...late].reduce((total, x) => total + x[key], 0);
  const cell = (text) => String(text ?? '').replace(/\|/g, '/');
  const lines = ['# Swarm train record', '',
    `${forests.length} forests, ${joins.length} joins, ${value.remoteRuns} remote runs. Findings: ${sum('findings')}, real ${sum('real')}, refuted ${sum('refuted')}, undecided ${sum('undecided')}.`, '',
    ...planReview.waived.map((w) => `- ${w.node} was built without a plan review. The owner: "${w.words}". Reason: ${w.reason}${w.findings.length ? `. The critic had found: ${w.findings.join('; ')}` : ''}`), '',
    ...(exempt.length ? ['Named tests that need not fail without their change. Only root may record one: check any that you did not make.', '', '| Test | Reason | Recorded | Commit |', '|---|---|---|---|', ...exempt.map((x) => `| ${[x.test, x.reason, x.time, x.commit].map(cell).join(' | ')} |`), ''] : []),
    ...(asked.length ? ['Files outside the path lists. Correct the plan by them; more than ' + ASK_LIMIT + ' requests of one forest mean that its list is wrong.', '',
      '| Forest | File | Answer | Reason |', '|---|---|---|---|', ...asked.map((row) => `| ${[row.forest, row.path, row.granted ? 'granted' : `not granted: ${row.why}`, row.reason].map(cell).join(' | ')} |`), ''] : []),
    ...(remarks.length ? [`${remarks.length} remarks of the plan review, ${planReview.remarks.unanswered} without an answer:`, '', ...planReview.remarks.forests.flatMap(({ forest, remarks: list }) => [`- ${forest}: ${list.length}`, ...list.map((x) => `  - ${x.id}: ${x.text} Answer: ${x.answer || 'none'}`)]), ''] : []),
    '| Forest | State | Critic | Tests | Security | Start | Built | Critic start | Critic end | Findings | Real |', '|---|---|---|---|---|---|---|---|---|---|---|',
    ...forests.map((f) => `| ${[f.id, f.because ? `${f.state}: ${f.because}` : f.state, f.marks.critic, f.marks.testsWhy && f.marks.tests === 'skipped' ? `skipped (${f.marks.testsWhy})` : f.marks.tests, f.marks.security, f.start, f.end, f.critic.start, f.critic.end, f.critic.findings, f.critic.real].map(cell).join(' | ')} |`), '',
    '| Join | End | Merged | Compiles | Suites run | Suites not run here | Red tests by cause |', '|---|---|---|---|---|---|---|',
    ...joins.map((j) => `| ${[j.id, j.end, j.merged.length, j.compiles ? 'yes' : 'no', j.ran.join(', ') || 'none', j.unproven.join(', ') || 'none', Object.entries(j.causes).map(([cause, n]) => `${cause}: ${n}`).join('; ') || 'none'].map(cell).join(' | ')} |`), ''];
  writeFileSync(join(state, 'report.md'), lines.join('\n'));
  return { json: join(state, 'report.json'), text: join(state, 'report.md'), ...value };
}

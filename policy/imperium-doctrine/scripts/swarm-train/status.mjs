// What the markers of a run prove against Git after an interruption: the `resume` argument of swarm-roadmap. A marker is a
// claim; only what a branch, a repair branch or the train really holds counts, and a joined state counts as tested only
// when a finished run of suites says so.
import { basename, join } from 'node:path';
import { unansweredFinding, unansweredOf } from './plan-kinds.mjs';
import { askedPaths } from './ask-path.mjs';
import { joinedForests, securityOf } from './security.mjs';
import { lackingOf, namedFinding, namedRows, namedStates, reportOf, undoFor } from './named-tests.mjs';
import { undosOf } from './undo.mjs';
import { ageOf, ancestry, chainOf, changedIn, gitIn, leftOpen, MOST_FILES, outsideItems, readEvents, readJson, readKind, sameCommit, SHA, slug, unnumbered } from './state.mjs';

export const numberOf = (entry) => Number(/-(\d+)$/.exec(entry.id)?.[1] || 0);
export const joinsOf = (state, name, damaged) => readKind(state, 'join', damaged)
  .filter((entry) => !name || slug(entry.repo ?? name) === slug(name)).sort((x, y) => numberOf(x) - numberOf(y));
/** A refused lease or a hand-over also leaves a marker; only a finished run of at least one suite tests a head. */
export const isTested = (entry) => entry.status === 'done' && (entry.compiles === false || Boolean(entry.ran?.length));

const unique = (list) => [...new Set(list)];

/**
 * The red tests of this computer that no later run showed green, each with its last red join: its suite, or without one
 * every suite that ran beside it, has to run again. The engine keeps the same rule while it runs. `joins` is one repository's, in order.
 */
export const redTests = (joins) => {
  const red = new Map();
  const same = (x, y) => x.trim().toLowerCase() === y.trim().toLowerCase();
  for (const entry of joins.filter(isTested)) {
    const ran = entry.ran || [];
    if (entry.compiles !== false) for (const [test, x] of red) if ((x.suite ? [x.suite] : x.among).every((name) => ran.some((other) => same(name, other)))) red.delete(test);
    for (const x of entry.failures || []) if (!x.remote) red.set(x.test, { ...x, among: ran, join: entry });
  }
  return [...red.values()];
};
/** The remote runs of a repository: `mark remote <repository>-<n>`. */
const repoOfId = (id) => slug(id).replace(/-\d+$/, '');
const remoteRunsOf = (state, name) => readKind(state, 'remote').filter((entry) => !name || repoOfId(entry.id) === slug(name));
/**
 * The runs a join may take: nobody took them, the same join did, or the join that took them never tested its head (a
 * refused lease, a hand-over, an interruption), so that what they reported is not lost with it.
 */
export function untakenRuns(state, name, id) {
  const tested = new Set(readKind(state, 'join').filter(isTested).map((entry) => slug(entry.id)));
  return remoteRunsOf(state, name).filter((entry) => !entry.join || entry.join === id || !tested.has(slug(entry.join)));
}
const saidOf = (joins, key) => unique(joins.flatMap((entry) => entry[key] || []));

/** The finding of a refused file; swarm-roadmap.js writes the same one from the builder's reply. */
const refusedFile = ({ id, forest, path, reason, line, owner, why }) => ({ id, severity: 'medium', where: path, scenario: `${forest} needs a change in ${path}, which it did not get (${why}): ${reason}`, fix: 'make this change there', test: 'the acceptance check that needs it', forest, needs: owner ? [owner] : [], ...(line ? { line } : {}) });

const branchOf = (mark) => mark.branch || `node/${slug(mark.id)}`;
/** What Git says of the commits, branches and worktrees that the markers of a run name, read once; `more` are further commits to ask about. */
export function historyOf({ state, repo, train }, more = []) {
  const git = gitIn(repo);
  const worktrees = new Map();
  const heads = [];
  let folder = '';
  for (const line of git('worktree', 'list', '--porcelain').split('\n').map((text) => text.trim())) {
    if (line.startsWith('worktree ')) folder = line.slice(9);
    if (line.startsWith('HEAD ')) heads.push(line.slice(5));
    if (line.startsWith('branch refs/heads/')) worktrees.set(line.slice(18), folder);
  }
  const tips = new Map(git('for-each-ref', '--format=%(objectname) %(refname:lstrip=2)', 'refs/heads').split('\n').map((text) => text.trim()).filter(Boolean)
    .map((line) => [line.slice(line.indexOf(' ') + 1), line.slice(0, line.indexOf(' '))]));
  const repairTips = new Map([...tips].filter(([branch]) => branch.startsWith('repair/')));
  const built = readKind(state, 'built');
  const marks = [...built, ...['review-before', 'review', 'finding', 'fixed', 'join', 'remote'].flatMap((kind) => readKind(state, kind))];
  const names = [train, ...repairTips.keys(), ...repairTips.values(), ...heads, ...built.map(branchOf), ...marks.flatMap((mark) => [mark.sha, ...mark.compileFixes || [], ...(mark.reports || []).map((x) => x.head), ...(mark.named || []).map((x) => x.sha), ...(Array.isArray(mark.failures) ? mark.failures.map((x) => x?.remote) : [])]), ...more];
  return { ...ancestry(repo, names), worktrees, tips, repairTips };
}

export function status({ state, repo, train, name = '', history = historyOf({ state, repo, train }) }) {
  const { worktrees, tips, repairTips } = history;
  const inRef = (sha, ref) => SHA.test(sha || '') && history.holds(sha, ref);
  const damaged = [];
  const stale = [];
  const read = (kind) => readKind(state, kind, damaged).filter((entry) => {
    if (typeof entry.sha === 'string') return true;
    damaged.push(`${kind}/${slug(entry.id)}.json`);
    return false;
  });
  const known = (kind, value, ...refs) => {
    if (refs.some((ref) => inRef(value.sha, ref))) return true;
    stale.push(`${kind}/${slug(value.id)}.json`);
    return false;
  };
  const repairBranches = [...repairTips.keys()];
  const joins = joinsOf(state, name, damaged).filter((entry) => known('join', entry, train));
  const head = joins.at(-1)?.sha || '';
  const last = joins.filter(isTested).at(-1);
  const tested = Boolean(last) && sameCommit(last.sha, head);

  const marks = read('built').filter((mark) => known('built', mark, branchOf(mark), train));
  const branches = marks.map(branchOf);
  const fixed = read('fixed').filter((value) => known('fixed', value, train, ...branches, ...repairBranches));
  const done = new Map(fixed.map((value) => [slug(value.id), value]));
  const forests = {};
  for (const [i, mark] of marks.entries()) {
    // A repair on the forest's own branch is newer than its built mark, and is what has to be read and joined.
    const sha = fixed.map((value) => value.sha).filter((fix) => inRef(fix, branches[i]) && inRef(mark.sha, fix)).reduce((newest, fix) => (inRef(newest, fix) ? fix : newest), mark.sha);
    forests[mark.id] = { sha, branch: branches[i], worktree: worktrees.get(branches[i]) || '', merged: Boolean(head) && inRef(sha, head), reviewed: false };
  }
  const findings = [];
  const add = (list, key, forest) => (list || []).filter((x) => x?.scenario?.trim() && x.where)
    // No reader can hold a repair back with a field that only the script writes.
    .forEach(({ needs, outside, line, question, ...x }, i) => findings.push({ ...x, id: `${key}-${i + 1}`, forest: x.forest || forest, repo: name, status: 'open', source: key.split('-')[0] }));
  for (const review of [...read('review-before'), ...read('review')]) {
    const forest = forests[review.id];
    if (!forest || !known('review', review, forest.branch, train)) continue;
    // Commits after the reviewed one are read again.
    forest.reviewed = sameCommit(review.sha, forest.sha) && review.coveredAll !== false && !review.moreFindings;
    if (review.securityTouched) forest.securityTouched = true;
    add(review.findings, `critic-${slug(review.id)}-${slug(review.sha.slice(0, 7))}`, review.id);
  }
  // What a builder left open: a check that needed a run goes to the next join, any other unmet one is a finding.
  const proven = new Set(saidOf(joins, 'proven'));
  const asked = askedPaths(state);
  for (const mark of marks) {
    const { unmet, needsProof } = leftOpen(mark);
    const left = [...needsProof, ...unmet].map((check, i) => ({ id: `${mark.id}#${i + 1}`, check }))
      .filter(({ id }) => !proven.has(id) && !done.has(`acceptance-${slug(id)}`));
    const forest = forests[mark.id];
    const refused = asked.filter((row) => row.forest === mark.id && !row.granted);
    const needs = refused.length ? { needs: unique(refused.map((row) => row.owner).filter(Boolean)) } : {};
    const joined = last && last.compiles !== false && inRef(forest.sha, last.sha);
    if (needsProof.length && !joined) forest.prove = left;
    else for (const { id, check } of left) findings.push({ id: `acceptance-${slug(id)}`, severity: 'medium', where: forest.branch, scenario: `acceptance check not met: ${check}`, fix: 'meet it', test: check, forest: mark.id, repo: name, status: 'open', source: 'acceptance', ...needs });
    // A file it asked for and did not get is one open point, for a repair once the join holds the forest.
    for (const row of refused) findings.push({ ...refusedFile(row), repo: name, status: 'open', source: 'path' });
    for (const id of unansweredOf(state, mark.id)) findings.push({ ...unansweredFinding(id, mark.id, forest.branch), repo: name, status: 'open', source: 'remark' });
  }
  // A run may refuse what its builder recorded as built, for example when no commit names a node. Its last word counts.
  const words = new Map(readEvents(state).filter((event) => ['built', 'ended', 'released'].includes(event.kind)).map((event) => [event.id, event]));
  for (const id of Object.keys(forests)) {
    const word = words.get(id);
    if (word?.kind === 'ended' && !done.has(`ended-${slug(id)}-1`)) findings.push({ id: `ended-${slug(id)}-1`, severity: 'high', where: forests[id].branch, scenario: `run ${word.runner} ended ${id} as ${word.state} after its builder had recorded it as built: the forest is not complete`, fix: 'compare the branch with the brief and acceptance checks of every node, and finish it', test: 'the acceptance checks of the forest', forest: id, repo: name, status: 'open', source: 'ended' });
  }
  // The two lists of named-tests.mjs, from the markers: only what the head holds counts, from the first report that holds it.
  const reports = joins.flatMap((entry) => (entry.reports || [reportOf(entry, entry.sha, [])]).map((report) => ({ ...report, away: unique([...report.away || [], ...entry.cannot || []]) })));
  const named = [];
  const hold = (rows) => {
    if (!rows.length || !head || !inRef(rows[0].at, head)) return;
    const first = reports.findIndex((report) => inRef(rows[0].at, report.head));
    named.push(...rows.map((x) => ({ ...x, from: first < 0 ? reports.length : first })));
  };
  const repaired = fixed.flatMap((fix) => (fix.named || []).map((x) => ({ id: fix.id, sha: x.sha, rows: namedRows('fix', x.tests, x.sha, x) })));
  for (const mark of marks) {
    const forest = forests[mark.id];
    Object.assign(forest, { tests: namedRows(mark.id, mark.tests, mark.sha, { security: mark.security, boundary: 'no' }), ...(mark.noTests ? { noTests: mark.noTests } : {}) });
    hold(forest.tests);
  }
  for (const { sha, rows } of repaired) {
    hold(rows);
    const own = head && inRef(sha, head) ? null : marks.find((mark, i) => inRef(sha, branches[i]));
    if (own) forests[own.id].tests.push(...rows);
  }
  const exempt = readKind(state, 'exempt');
  const undos = undosOf(state);
  const short = reports.some((report) => report.compiles) ? lackingOf(namedStates(named, reports, exempt, undos)) : [];
  // What has an undo no join used yet needs a join, not a repair.
  for (const [x, news] of short.map((x) => [x, x.weak ? undoFor(x, undos, reports) : {}])) if (!news.pending) findings.push({ ...namedFinding(x, news.why), forest: Object.keys(forests).find((id) => x.id === `${id}/${x.name}`) || '', repo: name, status: 'open', source: 'test' });
  // A marker without the key is older than this rule.
  for (const mark of marks) if (Array.isArray(mark.tests) && !forests[mark.id].tests.length && !mark.noTests) findings.push({ id: `test-${slug(mark.id)}`, severity: 'medium', where: forests[mark.id].branch, scenario: `${mark.id} names no new or changed test and gives no reason`, fix: 'write the tests of its acceptance items, or say why there are none', test: 'the tests themselves', forest: mark.id, repo: name, status: 'open', source: 'test' });
  const audits = {};
  const readings = read('finding').filter((marker) => known('finding', marker, train, ...repairBranches));
  for (const marker of readings) {
    if (marker.area && marker.coveredAll !== false && (!audits[marker.area] || inRef(audits[marker.area], marker.sha))) audits[marker.area] = marker.sha;
    if (marker.securityTouched) for (const id of marker.securityForests || []) if (forests[id]) forests[id].securityTouched = true;
    add(marker.findings, marker.id, '');
  }
  // What a merger saw while it made the train compile.
  for (const entry of joins) add(entry.findings, `merge-${slug(entry.id)}`, '');
  // A join hears of a remote failure once, so it stays open until its repair is marked, whatever later joins say.
  // The first join that heard of it names it. A later run without it, on a commit that holds the failing ones, ends it.
  const remote = new Map();
  for (const entry of joins.filter(isTested)) for (const x of entry.failures || []) {
    const old = remote.get(x.test);
    if (x.remote) remote.set(x.test, { ...x, join: old?.join || entry, failedAt: [...old?.failedAt || [], x.remote] });
  }
  const runs = remoteRunsOf(state, name).filter((entry) => Array.isArray(entry.failures));
  const over = (x) => runs.some((entry) => !entry.partial && !entry.failures.some((other) => other.test === x.test) && x.failedAt.every((sha) => !sameCommit(sha, entry.sha) && inRef(sha, entry.sha)));
  const failedAt = new Map();
  for (const x of [...redTests(joins), ...[...remote.values()].filter((entry) => !over(entry))]) {
    const { join: from, failedAt: shas = [], ...failure } = x;
    failedAt.set(`${slug(from.id)}-${slug(x.test).slice(0, 40)}`, shas);
    findings.push({ ...failure, key: x.test, id: `${slug(from.id)}-${slug(x.test).slice(0, 40)}`, severity: 'high', where: x.test, scenario: `${x.cause}: ${x.test} fails with ${x.signature}`, fix: 'repair the cause', forest: x.forests?.[0] || '', repo: name, status: 'open', source: 'join' });
  }
  if (last && last.compiles === false) findings.push({ id: `${slug(last.id)}-compile`, key: 'compile', cause: 'the train does not compile', severity: 'critical', where: train, scenario: 'the train does not compile', fix: 'repair the cause', test: 'the compile', forest: '', repo: name, status: 'open', source: 'join' });
  const verdicts = new Map(read('verdict').map((value) => [slug(value.id), value.verdict]));
  const questions = new Map(readKind(state, 'question').map((value) => [slug(value.id), value]));
  for (const x of findings) {
    // A repairer met a file that only root changes; the workflow asks the path again.
    const asks = questions.get(slug(x.id));
    if (asks) x.question = { path: asks.path, reason: asks.reason };
    let fix = done.get(slug(x.id));
    // A remote run that already held the repair and failed again shows that it repaired nothing.
    if (fix && x.remote && (failedAt.get(x.id) || []).some((sha) => inRef(fix.sha, sha))) fix = undefined;
    // A joined repair of a red test is unproven until the suite runs again.
    if (fix) x.status = x.source === 'join' && !x.remote && x.key !== 'compile' && head && inRef(fix.sha, head) ? 'unproven' : 'fixed';
    // What a join saw of a named test stays open; the workflow asks root when a verifier holds it to be right.
    else if (verdicts.get(slug(x.id)) === 'refuted' && short.some((y) => namedFinding(y).id === x.id)) x.refuted = true;
    else if (verdicts.get(slug(x.id)) === 'refuted' && x.source !== 'join') x.status = 'refuted';
    if (fix && fix.security !== 'no' && forests[x.forest]) forests[x.forest].securityTouched = true;
  }
  // A finished repair that no join holds yet joins next.
  const repairs = repairBranches.flatMap((branch) => {
    const own = fixed.filter((value) => inRef(value.sha, branch) && !(head && inRef(value.sha, head)) && !branches.some((other) => inRef(value.sha, other)));
    const tests = repaired.filter((x) => own.some((value) => value.id === x.id) && inRef(x.sha, branch) && !(head && inRef(x.sha, head))).flatMap((x) => x.rows);
    return own.length ? [{ branch, commit: repairTips.get(branch), ids: own.map((value) => value.id), ...(tests.length ? { tests } : {}) }] : [];
  });
  // Repairs on a repair branch that no reading of whole repairs has seen.
  const readers = readings.filter((marker) => marker.coveredAll !== false && /^(delta-|seam-.*-(all|between-areas)-\d+$)/.test(marker.id));
  // A line the merger added for a forest is a commit of the train itself, and later forests and repairs may stand on it.
  const byMerger = ({ id, sha }) => /^path-/.test(slug(id)) && head && inRef(sha, head);
  // The merger repairs compile errors on the train itself.
  const compiled = saidOf(joins, 'compileFixes').filter((sha) => inRef(sha, head));
  const unread = unique(fixed.filter((value) => byMerger(value) || (repairBranches.some((branch) => inRef(value.sha, branch)) &&
    !branches.some((branch) => inRef(value.sha, branch)))).map((value) => value.sha).concat(compiled).filter((sha) => !readers.some((marker) => inRef(sha, marker.sha))));
  // What the workflow needs to know which repairs and readings changed security code that no joined forest answers for.
  const origin = new Map(findings.map((x) => [slug(x.id), x]));
  // Its files come from Git: since the built commit on the branch of its forest, else since the joined state it was cut from.
  // The auditor reads what joins: the branch to its end, or its part in the joined head, and not only up to the marked commit.
  const parts = new Map();
  const partOf = (branch, held) => {
    if (!held || history.holds(branch, head)) return tips.get(branch);
    if (!parts.has(branch)) try { parts.set(branch, gitIn(repo)('merge-base', head, branch).trim()); } catch { parts.set(branch, tips.get(branch)); }
    return parts.get(branch);
  };
  const endOf = (sha, places) => {
    const ends = unique(places.filter((branch) => inRef(sha, branch)).map((branch) => partOf(branch, Boolean(head) && inRef(sha, head))).filter(Boolean));
    // A later repair branch is cut from a head that holds this one: the least of them is the repair's own.
    return ends.length ? ends.reduce((least, end) => (inRef(end, least) ? end : least)) : '';
  };
  const ranges = fixed.map((value) => {
    const x = origin.get(slug(value.id));
    const own = Boolean(forests[x?.forest]) && inRef(value.sha, forests[x.forest].branch);
    const from = (own ? marks.filter((mark) => mark.id === x.forest) : joins).findLast((entry) => !sameCommit(entry.sha, value.sha) && inRef(entry.sha, value.sha))?.sha || `${value.sha}^`;
    const sha = endOf(value.sha, own ? [forests[x.forest].branch] : repairBranches) || endOf(value.sha, branches) || value.sha;
    return { sha, security: value.security || 'yes', forest: x?.forest || '', where: x?.where || '', ...(x?.needs ? { needs: x.needs } : {}), ...(own ? { own } : {}), from };
  });
  ranges.push(...compiled.map((sha) => ({ sha, security: 'no', forest: '', where: '', from: `${sha}^` })));
  const filesOf = changedIn(repo, ranges.map((x) => [x.from, x.sha]));
  const fixes = ranges.map((x) => {
    const files = filesOf(x.from, x.sha);
    // Without a list the change counts as one of security files.
    return { ...x, ...(files && files.length <= MOST_FILES ? { files } : {}) };
  });
  const touched = readings.filter((marker) => marker.securityTouched).map((marker) => ({ sha: marker.sha, forests: marker.securityForests || [] }));
  const mode = readJson(join(state, 'mode.json'))?.mode;
  const own = unique([...read('started'), ...readKind(state, 'claim'), ...marks].map((entry) => entry.id)).filter((id) => !/^repair-/.test(id));
  const ran = last?.ran || [];
  return {
    resume: {
      // A repaired remote failure that no later run showed green still needs that run.
      ...(mode ? { mode } : {}), own, asked, forests, findings: findings.filter((x) => ['open', 'unproven'].includes(x.status) || (x.remote && x.status === 'fixed')).map((x) => (x.status === 'fixed' ? { ...x, seenGreen: false } : x)), repairs: repairBranches.length,
      reads: Math.max(0, ...readKind(state, 'finding').map(numberOf)),
      trains: { [name.toLowerCase()]: { head, tested, ran, audits, joins: Math.max(0, ...joins.map(numberOf)), repairs, named, reports, exempt, ...(undos.length ? { undos } : {}), unread, fixes, touched, compiles: last ? last.compiles !== false : true,
        suites: unique([...saidOf(joins, 'suites'), ...saidOf(joins, 'ran')]), calls: saidOf(joins, 'calls'), cannot: saidOf(joins, 'cannot'), unproven: saidOf(joins, 'unproven').filter((entry) => !ran.includes(entry)) } },
    },
    damaged, stale, ...(history.gap ? { gap: history.gap } : {}),
    claims: readKind(state, 'claim').map(({ id, holder, at }) => ({ id, runner: holder, at })),
    // Minutes of silence tell a stuck test run from a slow one.
    progressAgeSeconds: ageOf(join(state, 'progress.jsonl')),
  };
}

/**
 * Whether a joined state must stay on this machine: it holds a forest whose critic has not finished, security code or a
 * security repair without an audit of this very state, or a hole an auditor found that is neither fixed nor refuted. From
 * the markers as they are now, because a reader may find a security boundary after the join. With `latest`, a forest that
 * was repaired on its own branch also owes a reading of that repair: `latest.sha(id)` is its newest commit.
 */
export function owesReading(state, joined, upTo, latest) {
  const { secure, areaOf, covers, openAudits, loose } = securityOf(state, upTo.at);
  const covered = covers(upTo.sha);
  const reviews = readKind(state, 'review');
  const built = readKind(state, 'built');
  const late = readKind(state, 'finding').filter((entry) => entry.coveredAll !== false);
  const joins = joined.filter((entry) => numberOf(entry) <= numberOf(upTo));
  const ids = joinedForests(state, joins);
  // What no critic of its own read, the seam review of its area reads after the join, or its audit.
  const scoped = (entry, id, seams) => (entry.area ? secure.has(id) && entry.area === areaOf(id)
    : entry.id.startsWith('seam-') && seams.some((name) => name && new RegExp(`-${name}-\\d+$`).test(entry.id)));
  const readLate = (id) => {
    const since = (joins.find((entry) => entry.merged?.includes(id)) || upTo).at;
    return late.some((entry) => entry.at >= since && scoped(entry, id, ['all', areaOf(id)]));
  };
  // The repair is newer than what the critic read. The seam between areas reads whole repairs, so it counts here.
  const unreadRepair = (id, mark, review) => {
    const sha = latest?.sha(id);
    if (!sha || sameCommit(sha, mark.sha)) return false;
    const critic = review && review.coveredAll !== false && !review.moreFindings && latest.holds(sha, review.sha);
    return !critic && !late.some((entry) => scoped(entry, id, ['all', 'between-areas', areaOf(id)]) && latest.holds(sha, entry.sha));
  };
  return openAudits.length > 0 || (loose(ids).length > 0 && !covered('loose-repairs')) || [...ids].filter((id) => !id.startsWith('repair/')).some((id) => {
    const mark = built.find((entry) => entry.id === id);
    const review = reviews.find((entry) => entry.id === id);
    if (!mark) return true;
    if ((!review || review.coveredAll === false || review.moreFindings || (!sameCommit(review.sha, mark.sha) && review.at < mark.at)) && !readLate(id)) return true;
    return unreadRepair(id, mark, review) || (secure.has(id) && !covered(areaOf(id)));
  });
}

/** What keeps an earlier train from being finished: nobody may build on it and publish the later train in its place. */
function openIn(state, last, joins, { repo, name, history, nodes }) {
  const { resume } = status({ state, repo, train: last.sha, name, history });
  const train = resume.trains[name.toLowerCase()];
  // What only hosted CI or a person can show, by the item of the plan, holds no later train back.
  const outside = (x) => x.source === 'acceptance' && outsideItems(nodes.filter((n) => (n.forest || n.id) === x.forest)).some(({ check }) => slug(unnumbered(check)) === slug(unnumbered(x.test)));
  const findings = resume.findings.filter((x) => x.severity !== 'low' && x.status !== 'fixed' && !outside(x)).map((x) => x.id);
  const lacking = lackingOf(namedStates(train.named, train.reports, train.exempt, train.undos)).map((x) => x.id);
  const unheard = untakenRuns(state, name).filter((entry) => entry.failures?.length).map((entry) => entry.id);
  // A repair on the branch of a forest that this train holds would be missing from the next one, which counts the forest as done.
  const late = [...joinedForests(state, joins)].filter((id) => resume.forests[id] && !resume.forests[id].merged);
  return [lacking.length && `named tests without a pass: ${lacking.join(', ')}`, late.length && `the joined state lacks the newest commit of ${late.join(', ')}`, findings.length && `open findings: ${findings.join(', ')}`, train.repairs.length && `repairs no join holds: ${train.repairs.map((entry) => entry.branch).join(', ')}`,
    train.unread.length && `repairs nobody read: ${train.unread.join(', ')}`, unheard.length && `remote failures no join heard of: ${unheard.join(', ')}`,
    owesReading(state, joins, last, { sha: (id) => resume.forests[id]?.sha, holds: history.holds }) && 'a forest without a finished critic or reading of its repair, or security code without an audit',
    owesSeam(state, joins, { name, forests: resume.forests, holds: history.holds }) && 'no seam review read all of it'].filter(Boolean);
}

/**
 * The rule of seamAreas in swarm-roadmap.js, over the forests these joins hold: forests that share a path or build on each
 * other, above 12 every area with two of them. A built marker without these flags counts as sharing.
 */
function owesSeam(state, joins, { name, forests, holds }) {
  const marks = new Map(readKind(state, 'built').map((entry) => [entry.id, entry]));
  const ids = [...joinedForests(state, joins)].filter((id) => marks.has(id) && forests[id]);
  if (ids.length < 2) return false;
  const readings = readKind(state, 'finding').filter((entry) => entry.coveredAll !== false && slug(entry.id).startsWith(name ? `seam-${slug(name)}-` : 'seam-'));
  const unreadIn = (area, members) => !readings.some((entry) => new RegExp(`-${area}-\\d+$`).test(entry.id) && members.every((id) => holds(forests[id].sha, entry.sha)));
  const listed = (text, id) => String(text || '').split(',').some((other) => other !== id && ids.includes(other));
  const near = (id) => { const { deps, shares } = marks.get(id); return !shares || shares === '*' || listed(shares, id) || listed(deps, id); };
  if (ids.length <= 12) return ids.some(near) && unreadIn('all', ids);
  const areaOf = (id) => marks.get(id).area || '';
  const areas = unique(ids.map(areaOf)).filter((area) => ids.filter((id) => areaOf(id) === area).length > 1);
  const crosses = ids.filter((id) => String(marks.get(id).deps || '').split(',').some((other) => ids.includes(other) && areaOf(other) !== areaOf(id)));
  return areas.some((area) => unreadIn(area, ids.filter((id) => areaOf(id) === area))) || (crosses.length > 0 && unreadIn('between-areas', crosses));
}

/**
 * What a following train builds on: the last joined state per repository, and the forests that the earlier run and every
 * train below it hold. Only finished trains may carry another one: green, every finding closed, everything read, and each
 * inside the next. Git answers for the markers, so `repo`, or `repos` as name=checkout,name=checkout, names the
 * checkouts; `nodes` are those of the plan. `chain` is what the state of the following train keeps.
 */
export function earlierTrain(state, options = {}) {
  const below = chainOf(state);
  const chain = [];
  const heads = new Map();
  const gaps = [];
  for (const link of [...below, { state, held: [] }]) {
    const run = basename(link.state);
    const broken = (why) => new Error(link.state === state ? why : `${basename(state)} stands on the train ${run} (${link.state}), and that link of the chain is broken: ${why}`);
    let train;
    try { train = finishedTrain(link.state, options, [...heads.values()].map((head) => head.sha)); } catch (error) { throw broken(error.message); }
    const lost = link.held.filter((id) => !train.held.includes(id));
    if (lost.length) throw broken(`its joined states no longer hold ${lost.join(', ')}`);
    const names = Object.keys(train.bases);
    for (const name of names) {
      // A run of one repository may leave its name out.
      const key = [slug(name), ...(names.length === 1 && heads.size === 1 && (!name || heads.has('')) ? heads.keys() : [])].find((other) => heads.has(other));
      const old = heads.get(key);
      if (old && !train.holds[name](old.sha, train.bases[name])) throw new Error(`the chain of earlier trains is broken between ${old.run} and ${run}: the joined state ${train.bases[name]} of ${run} does not hold ${old.sha}, the last one of ${old.run}`);
      heads.delete(key);
      heads.set(slug(name), { name, sha: train.bases[name], run });
    }
    gaps.push(...train.gaps);
    chain.push({ run, state: link.state, bases: train.bases, held: train.held });
  }
  return { bases: Object.fromEntries([...heads.values()].map((head) => [head.name, head.sha])), held: unique(chain.flatMap((link) => link.held)), chain, ...(gaps.length ? { gap: unique(gaps).join('; ') } : {}) };
}

/** One finished train: its last joined states, its forests, and what Git says in each repository; `more` are the heads it should hold. */
function finishedTrain(state, { repo, repos, nodes = [] }, more) {
  const joins = readKind(state, 'join');
  if (!joins.length) throw new Error(`${state} holds no joined state`);
  const names = unique(joins.map((entry) => entry.repo || ''));
  const checkouts = new Map(pairsOf(repos).map(([name, path]) => [name.toLowerCase(), path]));
  const bases = {};
  const holds = {};
  const gaps = [];
  for (const name of names) {
    const all = joinsOf(state, name);
    const last = all.at(-1);
    const title = name || 'the earlier run';
    if (!isTested(last) || last.compiles === false || last.failures?.length || redTests(all).length) throw new Error(`the last joined state of ${title} is not green: finish that train first`);
    const checkout = checkouts.get(name.toLowerCase()) || (names.length === 1 ? repo || (checkouts.size === 1 ? [...checkouts.values()][0] : '') : '');
    if (!checkout) throw new Error(`name the checkout of ${title} with --repo or --repos: Git has to show that the earlier train is finished`);
    const history = historyOf({ state, repo: checkout, train: last.sha }, more);
    const gap = history.gap ? ` (${history.gap})` : '';
    // In another repository every marker is stale, so nothing would seem open.
    if (!history.holds(last.sha, last.sha)) throw new Error(`${checkout} does not know ${last.sha}, the last joined state of ${title}${gap}`);
    const open = openIn(state, last, all, { repo: checkout, name, history, nodes });
    if (open.length) throw new Error(`the train of ${title} is green but not finished; ${open.join('; ')}: finish that train first${gap}`);
    if (history.gap) gaps.push(history.gap);
    holds[name] = history.holds;
    bases[name] = last.sha;
  }
  return { bases, holds, gaps, held: [...joinedForests(state, joins)] };
}

/** [name, checkout] of name=checkout,name=checkout. */
const pairsOf = (repos) => String(repos || '').split(',').filter(Boolean).map((entry) => {
  const at = entry.indexOf('=');
  if (at < 1) throw new Error('--repos needs name=checkout,name=checkout');
  return [entry.slice(0, at).trim(), entry.slice(at + 1).trim()];
});

/** One `resume` for a train over several repositories: `repos` is name=checkout,name=checkout. A marker is stale only when no repository knows it. */
export function statusOfAll({ repos, ...options }) {
  const all = pairsOf(repos).map(([name, repo]) => status({ ...options, name, repo }));
  if (!all.length) throw new Error('--repos names no repository');
  const [first, ...others] = all;
  const parts = all.map((entry) => entry.resume);
  return { ...first,
    resume: { ...first.resume, forests: Object.assign({}, ...parts.map((part) => part.forests)), findings: parts.flatMap((part) => part.findings),
      repairs: Math.max(...parts.map((part) => part.repairs)), trains: Object.assign({}, ...parts.map((part) => part.trains)), own: unique(parts.flatMap((part) => part.own)) },
    ...(all.some((entry) => entry.gap) ? { gap: unique(all.map((entry) => entry.gap).filter(Boolean)).join('; ') } : {}),
    stale: first.stale.filter((file) => others.every((entry) => entry.stale.includes(file))) };
}

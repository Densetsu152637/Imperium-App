#!/usr/bin/env node
// State of a swarm train run (skill swarm, train.md): markers that agents write, what they prove against Git after an
// interruption, and what several runs of one train share. Every command takes --state <dir>, or --state-of <checkout>
// with --run <name> for doctrine-swarm/<name> in the Git common folder.
//   mark <kind> <id> --sha <sha> [--file <json>] [--mode m] [--branch b] [--worktree w] [--repo-name r] [--area a] [--security yes|no] [--guards yes|no]
//        built needs a --file with an answer for the acceptance checks; join takes --unrun <suite>... for suites that may stay unproven,
//        and --known <id>=<suite>... for the ids its reply uses
//   status --repo <checkout> --train <branch> [--name <repository>]    prints the `resume` argument of swarm-roadmap;
//        a train over several repositories: --repos <name>=<checkout>,<name>=<checkout> --train <branch>
//   contained --repo <checkout> --head <sha> --units id=sha,id=sha     which units the train holds, as Git says it
//   changed --repo <checkout> --from <commit> --to <commit>     the files a repair changed, as Git says it; of very many only the count
//   security-fixed --for a,b     Git showed that these repairs changed files of a security forest: their marks say so from now on
//   exempt <test id> --sha <commit that named it> --reason <why>     root only: this test need not fail without its change
//   undo <forest or repair> --checkout <worktree> --sha <commit> --base <commit> [--paths a,b] --patch <file> --for-test <name>... --run <command>
//        keep the patch that switches off what these tests guard: it has to apply to the commit, to change only files of the
//        forest, and no test. undo-on <undo,undo> --checkout <worktree> --repo-name <r> takes that out, undo-off --repo-name <r> puts it back
//   remote-news --join <join id>     what the remote runs that no tested join has heard of yet reported
//   cannot-run <join id> --suite <name>     a reader confirmed that this computer cannot run a suite the merger left out
//   rename-suite <join id> --from <name> --to <owed name>     a merger named a suite that it ran in other words
//   take --want a,b --count n --since n [--wait s] [--ended a=state] [--min-free GB] [--max-worktrees n]
//        [--plan-tool <file> --plan <plan> --checkout <dir> --into <dir>]
//   target take|release --holder <id> --dir <folder>...      one shared build folder per holder
//   release --runner <n> [--plan-tool <file> --plan <plan>]    give back the claims of a run that is gone
//   clean --repo <checkout> --train <branch> [--ended <repair>,...]     remove this run's worktrees whose forest is in the joined train
//   ask <path> --forest <id> --reason <text> --checkout <worktree> [--plan <plan>] [--root-only a,b] [--generated a,b] [--line <text>]
//        a builder needs one file outside its paths: grants it at once, or names the owner; --line is the one line it needs in a
//        Markdown file of the documentation, a changelog or a README
//   asked [--for a,b]     every such request with its answer
//   show <kind> [<id>] | notices --for a,b | progress "<text>" | next-join --after <n> [--wait s] | report | dir
//   nodes <plan> [--state <dir>]  the `nodes` and `planReview` arguments from a plan folder, or a JSON file with nodes
//   launch <plan> --script <swarm-roadmap.js> --out <file>     a copy of the script that carries both, for a large plan;
//        a very large one has part files beside it. It also writes the matching implement-node there and names it as the child;
//        long notes stay in the state folder, where the builder reads them with `show note <id>`.
//        With the options of `status` (--train, --repo or --repos, --name) the copy also carries `resume`; with
//        --after <state folder of an earlier run> and --repo or --repos it is the following train, on the joined state of
//        that run and of every train below it, which all have to be finished
//   plan-review close <plan> --repos <name>=<checkout>,... --script <plan-check.js> --out <file> [--only a,b] [--again a] [--max n]
//        a copy of plan-check that carries the nodes without a passed review; without --script it prints the `close` argument.
//        --again asks once more about an unchanged node whose defect was corrected in another node; --again older about every
//        node whose findings were recorded before findings had a kind
//   plan-review record <file>     store the verdicts of a plan-check result; prints what blocks, by forest
//   plan-review remarks <plan> <file>     for a plan whose tool keeps the reviews: store the remarks of a plan-check result,
//        which that tool does not take
//   remarks [--for a,b]     the remarks of the plan review for nodes or forests, with the builders' answers
//   plan-review waive <plan> <node> --words <the owner's words> --reason <why>     root only
//   admit <plan> --forests a,b    let corrected and newly reviewed forests join the running train
import { appendFileSync, mkdirSync, readFileSync, realpathSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { askedPaths, askPath } from './swarm-train/ask-path.mjs';
import { clean, releaseClaims, releaseTargets, take, takeTarget } from './swarm-train/hand-out.mjs';
import { admit, closeReview, keepRemarks, launchScript, loadPlan, recordReview, reviewsOf, waiveReview } from './swarm-train/plan-review.mjs';
import { addReply, exemptList, namedRows, reportOf, withNames } from './swarm-train/named-tests.mjs';
import { remarksOf } from './swarm-train/plan-kinds.mjs';
import { report } from './swarm-train/report.mjs';
import { ancestry, changedFiles, gitIn, logEvent, MOST_FILES, readJson, readKind, sameCommit, SHA, slug, stateFolder, writeJson } from './swarm-train/state.mjs';
import { recordUndo, isTakenOut, undoOff, undoOn } from './swarm-train/undo.mjs';
import { earlierTrain, historyOf, isTested, joinsOf, numberOf, owesReading, status, statusOfAll, untakenRuns } from './swarm-train/status.mjs';

export { slug, status };
const KINDS = ['started', 'built', 'reading', 'review', 'finding', 'verdict', 'fixed', 'join', 'notice', 'remote', 'question'];

export function mark({ state, kind, id, sha, file, mode, branch, worktree, runner, ...more }) {
  if (!KINDS.includes(kind)) throw new Error(`unknown kind ${kind}: ${KINDS.join(', ')}`);
  if (!isAbsolute(state)) throw new Error('the state folder must be absolute');
  if (!id) throw new Error('mark needs an id');
  if (!SHA.test(sha || '')) throw new Error('mark needs --sha, a commit id');
  if (kind === 'join' && isTakenOut(state, more['repo-name'])) throw new Error('an undo is still applied: run undo-off, and see that no commit holds it, before you record the join');
  let reply = file ? JSON.parse(readFileSync(file, 'utf8')) : {};
  const by = String(runner || 1);
  // The lead, and a resume, know the answers of a builder from here alone.
  if (kind === 'built' && !(Array.isArray(reply.acceptance) && reply.acceptance.length && reply.acceptance.every((item) => item?.check && typeof item.pass === 'boolean'))) {
    throw new Error('mark built needs --file <JSON {"acceptance": [{"check", "pass"}], "needsProof": []}> with an answer, true or false, for every acceptance check');
  }
  if (kind === 'question' && ![reply.path, reply.reason].every((text) => typeof text === 'string' && text.trim())) throw new Error('mark question needs --file <JSON {"path", "reason"}>: the file only root changes, and why');
  mkdirSync(join(state, kind), { recursive: true });
  const path = join(state, kind, `${slug(id)}.json`);
  const old = readJson(path);
  // Several mergers write one join after another, and what the first merged stays merged.
  if (kind === 'join') {
    reply = withNames(reply, Object.fromEntries((more.known || []).map((entry) => [entry.slice(0, entry.indexOf('=')), entry.slice(entry.indexOf('=') + 1)])));
    const reports = [...old?.reports || [], reportOf(reply, sha, more.unrun || [])];
    if (old) reply = addReply(old, reply, sameCommit(old.sha, sha));
    reply.reports = reports;
  }
  // Each repair of one finding keeps the tests it named.
  if (kind === 'fixed') reply.named = [...old?.named || [], { sha, tests: reply.tests || [], security: more.guards, boundary: more.security }];
  // A suite that may stay unproven and did not run is unproven, whether or not the merger says so.
  const same = (x, y) => x.trim().toLowerCase() === y.trim().toLowerCase();
  const unrun = kind === 'join' && reply.status === 'done' ? (more.unrun || []).filter((name) => ![...reply.ran || [], ...reply.unproven || []].some((other) => same(name, other))) : [];
  if (unrun.length) reply.unproven = [...reply.unproven || [], ...unrun];
  // A second reading of a forest does not erase the findings of the first.
  if (kind === 'review' && old && !sameCommit(old.sha, sha)) {
    mkdirSync(join(state, 'review-before'), { recursive: true });
    writeJson(join(state, 'review-before', `${slug(id)}-${old.sha.slice(0, 7)}.json`), old);
  }
  const extra = { ...(branch ? { branch } : {}), ...(worktree ? { worktree: resolve(worktree) } : {}), ...(more['repo-name'] ? { repo: more['repo-name'] } : {}), ...(more.area ? { area: more.area } : {}), ...(more.deps ? { deps: more.deps } : {}), ...(more.shares ? { shares: more.shares } : {}), ...(more.security ? { security: more.security } : {}), ...(more['security-pending'] ? { securityPending: true } : {}), ...(more.partial === 'yes' ? { partial: true } : {}) };
  writeJson(path, { ...reply, ...extra, id, sha, at: new Date().toISOString(), runner: by });
  logEvent(state, { kind, id, sha, runner: by, ...(branch ? { branch } : {}), ...(worktree ? { worktree } : {}) });
  if (kind === 'built') releaseTargets(state, id);
  if (mode) writeJson(join(state, 'mode.json'), { mode });
}

/** A merger ran an owed suite but named it otherwise: from now on its join marker holds the owed name. */
export function renameSuite(state, id, { from, to }) {
  const path = join(state, 'join', `${slug(id || '')}.json`);
  const marker = readJson(path);
  if (!marker || !from || !to) throw new Error('rename-suite <join id> --from <name in the marker> --to <owed name>');
  const same = (name) => String(name).trim().toLowerCase() === from.trim().toLowerCase();
  if (!(marker.ran || []).some(same)) throw new Error(`join ${id} did not run ${from}`);
  for (const key of ['ran', 'suites', 'unproven']) if (marker[key]) marker[key] = [...new Set(marker[key].map((name) => (same(name) ? to : name)))];
  for (const x of [...marker.failures || [], ...(marker.reports || []).flatMap((report) => report.tests)]) if (x.suite && same(x.suite)) x.suite = to;
  for (const report of marker.reports || []) report.ran = report.ran.map((name) => (same(name) ? to : name));
  writeJson(path, marker);
}

/** The merger's word that this computer cannot run a suite counts only once a reader confirmed it. */
export function cannotRun(state, id, { suite }) {
  const path = join(state, 'join', `${slug(id || '')}.json`);
  const marker = readJson(path);
  if (!marker || !suite?.trim()) throw new Error('cannot-run <join id> --suite <name>');
  writeJson(path, { ...marker, cannot: [...new Set([...marker.cannot || [], suite.trim()])] });
}

/** Root's word that a named test, as one commit named it, need not fail without its change. A builder's commands name a runner. */
export function exemptTest(state, id, { sha, reason, runner }) {
  if (runner) throw new Error('only root exempts a test, never an agent of a run');
  if (!SHA.test(sha || '') || !String(reason || '').trim()) throw new Error('exempt <test id> --sha <the commit that named it> --reason <why it need not fail without its change>');
  const known = [...readKind(state, 'built').flatMap((mark) => namedRows(mark.id, mark.tests, mark.sha)), ...readKind(state, 'fixed').flatMap((mark) => (mark.named || []).flatMap((x) => namedRows('fix', x.tests, x.sha)))];
  const row = known.find((x) => x.id === id && sameCommit(x.at, sha));
  if (!row) throw new Error(`no builder or repair named the test ${id} in ${sha}`);
  mkdirSync(join(state, 'exempt'), { recursive: true });
  writeJson(join(state, 'exempt', `${slug(id)}-${row.at.slice(0, 12)}.json`), { id, at: row.at, reason: reason.trim(), recorded: new Date().toISOString() });
}

const pause = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
/** The first joined state after `after`, for root to publish; null when none came in time. */
export function nextJoin(state, { after = 0, name = '', wait = 0 }) {
  const until = Date.now() + Number(wait) * 1000;
  for (;;) {
    const joined = joinsOf(state, name);
    const found = joined.find((entry) => numberOf(entry) > Number(after));
    if (found || Date.now() >= until) return found ? { number: numberOf(found), sha: found.sha, compiles: found.compiles !== false, failures: (found.failures || []).length, tested: isTested(found), securityPending: Boolean(found.securityPending) || owesReading(state, joined, found) } : null;
    pause(Math.min(5000, Math.max(50, until - Date.now())));
  }
}

/**
 * The remote runs that no tested join has heard of yet, for one join: { read: [sha], failures: [{ ..., remote: sha }] }. The
 * same join gets the same answer again, because it may be handed over; a later one only when that join tested nothing.
 */
export function remoteNews(state, { join: id }) {
  const repo = slug(id || '').replace(/-\d+$/, '');
  if (!repo) throw new Error('remote-news needs --join <repository>-<n>');
  const runs = untakenRuns(state, repo, id);
  for (const entry of runs) writeJson(join(state, 'remote', `${slug(entry.id)}.json`), { ...entry, join: id });
  // A partly run one did not show what it left out, so it is not a run that can end a failure.
  return { read: runs.filter((entry) => !entry.partial).map((entry) => entry.sha), failures: runs.flatMap((entry) => (entry.failures || []).map((x) => ({ ...x, remote: entry.sha }))) };
}

const COMMANDS = {
  mark: (state, words, options) => mark({ ...options, state, kind: words[0], id: words[1] }),
  status: (state, _, options) => {
    if (!(options.repo || options.repos) || !options.train) throw new Error('status needs --repo or --repos, and --train');
    return options.repos ? statusOfAll({ ...options, state }) : status({ ...options, state });
  },
  // `ran` shows the workflow that the command itself answered.
  take: (state, _, options) => ({ ran: true, ...take(state, options) }),
  target: (state, [action], options) => {
    if (action === 'take') return takeTarget(state, options);
    if (action !== 'release' || !options.holder) throw new Error('target take|release --holder <id>');
    return void releaseTargets(state, options.holder);
  },
  release: (state, _, options) => ({ released: releaseClaims(state, options) }),
  contained: (state, _, { repo, head, units }) => {
    if (!repo || !SHA.test(head || '')) throw new Error('contained needs --repo, --head and --units');
    gitIn(repo)('cat-file', '-e', `${head}^{commit}`);
    const asked = String(units || '').split(',').filter(Boolean).map((unit) => [unit.slice(0, unit.lastIndexOf('=')), unit.slice(unit.lastIndexOf('=') + 1)]);
    const { holds, gap } = ancestry(repo, [head, ...asked.map(([, sha]) => sha)]);
    const contained = asked.filter(([, sha]) => holds(sha, head)).map(([id]) => id);
    logEvent(state, { kind: 'contained', ids: contained, head, runner: String(1) });
    return { ran: true, contained, ...(gap ? { gap } : {}) };
  },
  changed: (_, __, { repo, from, to }) => {
    if (!repo || !from || !SHA.test(to || '')) throw new Error('changed needs --repo, --from and --to');
    const files = changedFiles(repo, from, to);
    return { ran: true, count: files.length, files: files.length > MOST_FILES ? [] : files };
  },
  exempt: (state, [id], options) => exemptTest(state, id, options),
  undo: (state, [unit], options) => recordUndo(state, unit, options),
  'undo-on': (state, [keys], options) => undoOn(state, keys, options),
  'undo-off': (state, _, options) => undoOff(state, options),
  'security-fixed': (state, _, options) => {
    const wanted = String(options.for || '').split(',').map(slug);
    const found = readKind(state, 'fixed').filter((entry) => wanted.includes(slug(entry.id)));
    for (const entry of found) writeJson(join(state, 'fixed', `${slug(entry.id)}.json`), { ...entry, security: 'yes', named: (entry.named || []).map((x) => (x.sha === entry.sha ? { ...x, boundary: 'yes' } : x)) });
    return { ran: true, corrected: found.map((entry) => entry.id) };
  },
  clean: (state, _, options) => {
    const history = historyOf({ ...options, state });
    return clean(state, { ...options, head: status({ ...options, state, name: '', history }).resume.trains[''].head, holds: history.holds });
  },
  show: (state, [kind, id]) => {
    const all = readKind(state, kind);
    return id ? all.find((entry) => entry.id === id) : all;
  },
  'remote-news': (state, _, options) => remoteNews(state, options),
  notices: (state, _, options) => {
    const wanted = String(options.for || '').split(',');
    return readKind(state, 'notice').filter((entry) => wanted.includes(entry.id)).map(({ id, sha, text }) => ({ forest: id, commit: sha, text }));
  },
  remarks: (state, _, options) => remarksOf(state, options),
  ask: (state, [path], options) => askPath(state, { ...options, path }),
  asked: (state, _, options) => askedPaths(state, options),
  progress: (state, [text]) => {
    mkdirSync(state, { recursive: true });
    appendFileSync(join(state, 'progress.jsonl'), `${JSON.stringify({ at: new Date().toISOString(), text })}\n`);
  },
  'rename-suite': (state, [id], options) => renameSuite(state, id, options),
  'cannot-run': (state, [id], options) => cannotRun(state, id, options),
  'next-join': (state, _, options) => nextJoin(state, options),
  'plan-review': (state, [action, ...rest], options) => {
    if (action === 'close') return closeReview(state, rest[0], options);
    if (action === 'record') return recordReview(state, rest[0]);
    if (action === 'remarks') return keepRemarks(state, rest[0], rest[1]);
    if (action === 'waive') return void waiveReview(state, rest[0], rest[1], options);
    throw new Error('plan-review close <plan> | record <file> | remarks <plan> <file> | waive <plan> <node>');
  },
  launch: (state, [source], { script, out, after, ...options }) => {
    // A checkout without the train to ask about would give a copy without the finished state.
    if ((options.repo || options.repos) && !options.train && !after) throw new Error('launch with --repo or --repos needs --train <branch>, or --after <state folder> for a following train');
    const found = options.train ? COMMANDS.status(state, [], options) : null;
    const { resume, ...checked } = found || {};
    const earlier = after ? { state: resolve(after), ...earlierTrain(resolve(after), { ...options, nodes: loadPlan(source).nodes }) } : undefined;
    const copy = launchScript(state, source, { script, out, resume, earlier });
    // Every such record of this run and of the trains below it, so that root sees one it did not make.
    const exempt = [...(earlier?.chain || []).map((link) => link.state), state].flatMap((folder) => exemptList(readKind(folder, 'exempt')));
    return { ...copy, ...(exempt.length ? { exempt } : {}), ...(earlier ? { after: earlier.chain.map((link) => link.run), ...(earlier.gap ? { gap: earlier.gap } : {}) } : {}), ...(resume ? { resumed: { forests: Object.keys(resume.forests).length, findings: resume.findings.length }, ...checked } : {}) };
  },
  admit: (state, [source], options) => admit(state, source, options),
  report: (state) => report(state),
  dir: (state) => { mkdirSync(join(state, 'logs'), { recursive: true }); return state; },
};

function main(argv) {
  const [command, ...rest] = argv;
  const options = {};
  const words = [];
  for (let i = 0; i < rest.length; i++) {
    if (!rest[i].startsWith('--')) words.push(rest[i]);
    else {
      const key = rest[i].slice(2);
      const value = rest[++i];
      options[key] = ['dir', 'unrun', 'known', 'for-test'].includes(key) ? [...options[key] || [], value] : value;
    }
  }
  if (command === 'nodes') {
    const plan = loadPlan(words[0]);
    const nodes = reviewsOf(options.state || options['state-of'] ? stateFolder(options) : '', plan);
    return { nodes: plan.nodes, unflagged: plan.unflagged, planReview: { nodes } };
  }
  if (!Object.hasOwn(COMMANDS, command)) throw new Error(`usage: swarm-train.mjs <${[...Object.keys(COMMANDS), 'nodes'].join('|')}> ...; see the head of this file`);
  return COMMANDS[command](stateFolder(options), words, options);
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  try {
    const value = main(process.argv.slice(2));
    if (value !== undefined && value !== null) process.stdout.write(`${typeof value === 'string' ? value : JSON.stringify(value)}\n`);
  } catch (error) {
    process.stderr.write(`swarm-train: ${error.message}\n`);
    process.exitCode = 1;
  }
}

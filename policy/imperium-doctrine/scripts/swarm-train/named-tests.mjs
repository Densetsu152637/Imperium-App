// Which of the tests that builders and repairers name a join has shown. This is the only rule for it: the engine
// (workflows/swarm-roadmap.js) holds the same text, because a workflow script cannot import, and a test compares the two.
import { slug } from './state.mjs';

// swarm-train:named:begin
// Two append-only lists go in, and nothing is ever taken out of them. A row says who named which test for which item, and
// `from`, the first report whose head holds it. A report is one reply of a merger. The answer is computed each time.
const plain = (name) => String(name ?? '').trim().toLowerCase();
const sameHead = (x, y) => Boolean(x && y) && (x.startsWith(y) || y.startsWith(x));
/**
 * The rows of one builder or, by 'fix', of a repair; only a repair may put a test in the place of a named one. A test guards
 * security code unless both recorded facts say no: `security`, the forest or what was repaired, and `boundary`, the change.
 */
export const namedRows = (by, tests, at, facts) => (Array.isArray(tests) ? tests : []).filter((x) => x?.name?.trim())
  .map(({ name, item, replaces }) => ({ id: `${by}/${name.trim()}`, name: name.trim(), item: item || '', at, guard: facts?.security !== 'no' || facts.boundary !== 'no', ...(by === 'fix' && replaces ? { replaces } : {}) }));
export const reportOf = (reply, head, away) => ({ head, compiles: reply.compiles !== false, ran: reply.ran || [], tests: reply.tests || [], away, ...(reply.undos?.length ? { undos: reply.undos } : {}) });
/** Whether an undo is for this test: its builder gives the bare name, a repairer the id. */
const isFor = (undo, x) => undo.tests.some((name) => name === x.id || (name === x.name && [undo.unit, 'fix'].some((by) => x.id === `${by}/${name}`)));
/**
 * Every named test with its state: passed, failed, not run, open (no report, or a guard not shown failing), away (only
 * another machine runs its suite) or replaced (its successor passed). The newest head with a word on the test decides, and
 * on one head the worst result; "not run" is no result, so a later reply on the same head may add one. A successor guards what
 * its predecessors did. That it fails without its change counts only with an undo recorded for it: the word of a merger alone
 * is no proof. `exempt` is root's word that a test, as one commit named it, need not fail without its change.
 */
export const namedStates = (named, reports, exempt = [], undos = []) => {
  const guards = (id, seen) => {
    const rows = named.filter((x) => x.id === id);
    return !rows.length || rows.some((x) => x.guard || (x.replaces && !seen.includes(x.replaces) && guards(x.replaces, [...seen, x.replaces])));
  };
  const judge = (id, seen) => {
    const rows = named.filter((x) => x.id === id);
    const from = Math.max(...rows.map((x) => x.from));
    const guard = guards(id, [id]);
    const shown = reports.slice(from).some((x) => x.compiles && x.tests.some((y) => y?.id === id && y.withoutChange === 'failed' && undos.some((undo) => undo.id === y.undo && isFor(undo, rows[0]))));
    const says = (state, why = '', weak = false) => ({ ...rows.at(-1), from, guard, state, why, ...(shown ? { shown } : {}), ...(weak ? { weak } : {}) });
    if (named.some((x) => x.replaces === id && x.from >= from && !seen.includes(x.id) && ['passed', 'replaced'].includes(judge(x.id, [...seen, x.id]).state))) return says('replaced');
    const later = reports.slice(from).filter((x) => x.compiles);
    const told = later.flatMap((x) => x.tests.filter((y) => y?.id === id).map((y) => ({ ...y, head: x.head, away: (x.away || []).some((name) => plain(name) === plain(y.suite)) })));
    if (!told.length) return says('open', 'did not run in any join');
    const now = told.filter((x) => sameHead(x.head, told.at(-1).head));
    const ran = later.filter((x) => sameHead(x.head, told.at(-1).head)).flatMap((x) => x.ran.map(plain));
    if (now.some((x) => x.result === 'failed')) return says('failed', 'fails');
    if (!now.some((x) => x.result === 'passed' && ran.includes(plain(x.suite)))) return now.some((x) => x.result !== 'passed' && x.away) ? says('away', 'runs on another machine only') : now.some((x) => x.result === 'passed') ? { ...says('not run', 'has a report that names no suite that ran'), misfit: true } : says('not run', 'did not run in the join');
    if (!guard || exempt.some((x) => x.id === id && x.reason?.trim() && x.at === rows.at(-1).at)) return says('passed');
    // A better undo of the same test takes the place of one that switched nothing off.
    if (now.some((x, i) => x.withoutChange === 'passed' && !(x.undo && now.slice(i).some((y) => y.withoutChange === 'failed' && y.undo && y.undo !== x.undo)))) return says('failed', 'passes also without the change it guards', true);
    return shown ? says('passed') : says('open', 'was not shown to fail without the change it guards', true);
  };
  return [...new Set(named.map((x) => x.id))].map((id) => judge(id, [id]));
};
/** Root's records as every account shows them. */
export const exemptList = (list) => list.map(({ id, at, reason, recorded }) => ({ test: id, commit: at, reason, time: recorded }));
/** The newest undo for a test, `pending` while no join used it; `why` is what stands against it. */
export const undoFor = (x, undos, reports) => {
  const undo = undos.filter((u) => isFor(u, x)).at(-1);
  if (!undo) return { why: 'it has no undo' };
  const bad = reports.flatMap((r) => r.undos || []).findLast((y) => y.undo === undo.id);
  const used = reports.some((r) => r.tests.some((y) => y?.id === x.id && y.undo === undo.id && y.withoutChange));
  return { undo, pending: !bad && !used, why: bad ? `its undo ${undo.id} is ${bad.result}: ${bad.message || 'no message'}` : used ? `its undo ${undo.id} was used` : `no join came to its undo ${undo.id}` };
};
/** What nobody may call finished. */
export const lackingOf = (states) => states.filter((x) => ['open', 'failed', 'not run'].includes(x.state));
export const namedFinding = (x, more = '') => ({ id: `test-${slug(x.id)}`, severity: x.state === 'away' ? 'low' : 'medium', where: x.name, scenario: `the named test ${x.name} ${x.why}${more && `; ${more}`}`, fix: x.weak ? 'record an undo for it that switches off just what it guards; when it passes even so, make it stricter' : 'register the test with its suite, and make it pass, and fail without its change', test: x.id });
/** A reply with the names of its suites for the ids of the prompt; `newSuites` gives the ids of those it did not list. */
export const withNames = (reply, known) => {
  const names = new Map([...Object.entries(known), ...(reply.newSuites || []).map((x) => [x.id, x.name])]);
  const nameOf = (id) => names.get(id) || id;
  const named = (list) => (list || []).map((x) => (x.suite ? { ...x, suite: nameOf(x.suite) } : x));
  const each = (list) => [...new Set((list || []).map(nameOf))];
  return { ...reply, ran: each(reply.ran), unproven: each(reply.unproven), suites: each([...reply.suites || [], ...(reply.newSuites || []).map((x) => x.id)]), failures: named(reply.failures), ...(reply.tests ? { tests: named(reply.tests) } : {}) };
};
/** A further reply of the same join: nothing an earlier one said is lost, and on the same head its results count on. */
export const addReply = (old, reply, onSameHead) => {
  const both = (key) => [...new Map([...old[key] || [], ...reply[key] || []].map((x) => [JSON.stringify(x), x])).values()];
  const kept = { ...reply, ...Object.fromEntries(['merged', 'calls', 'proven', 'cannot', 'compileFixes', 'findings', 'remoteRead', 'undos'].filter((key) => old[key] || reply[key]).map((key) => [key, both(key)])), suites: [...new Set([...old.suites || [], ...old.ran || [], ...reply.suites || []])] };
  if (!onSameHead) return kept;
  const ran = both('ran');
  return { ...kept, status: old.status === 'done' ? 'done' : reply.status, compiles: old.status === 'done' && old.compiles === false ? false : reply.compiles, ran, failures: both('failures'), unproven: both('unproven').filter((name) => !ran.some((other) => plain(other) === plain(name))) };
};
// swarm-train:named:end

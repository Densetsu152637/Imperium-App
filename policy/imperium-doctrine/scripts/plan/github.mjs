// Everything the plan tool asks GitHub, through the signed-in `gh`. Requests are fixed texts; the only values that go in
// are repository names, pull request numbers, and commits, dates and page cursors that GitHub itself returned. Branch
// patterns, node IDs and every other text of a plan stay here: branches are listed whole and compared on this side.
// Answers come back as plain data. Nothing here writes to GitHub.
import { execFileSync } from 'node:child_process';
import { gitEnv } from './git.mjs';
import { attempt, err, ok } from './result.mjs';
import { revertClaims } from './reverts.mjs';
import { clean } from './text.mjs';
import { programPath } from '../lib/helpers.mjs';

/** No request is sent while fewer points than this are left in the hour, so other work keeps some. */
export const MIN_POINTS = 500;
/** GitHub's own limit for the files of one pull request; above it the pull request counts as touching everything. */
export const MAX_FILES = 3000;
const MAX_BRANCHES = 5000;
const SHA_RE = /^[0-9a-f]{40}$/;

const LIMIT = 'rateLimit { remaining resetAt }';
const PAGE = 'pageInfo { hasNextPage endCursor }';
const FILES = `files(first: 100) { nodes { path } ${PAGE} }`;
// LIGHT is enough to match a pull request and to see what it reverts. Commits, checks and issues cost GitHub far more time,
// so they are read only for open, recorded and reverting pull requests.
const LIGHT = 'number title body state isDraft headRefName headRefOid baseRefName isCrossRepository authorAssociation mergedAt updatedAt changedFiles mergeCommit { oid }';
const PULL = `${LIGHT} commits(first: 100) { nodes { commit { oid } } ${PAGE} }
  last: commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  closingIssuesReferences(first: 5) { nodes { number repository { nameWithOwner } } }`;
const inRepo = (variables, body) => `query($owner: String!, $name: String!${variables}) { ${LIMIT} repository(owner: $owner, name: $name) { ${body} } }`.replace(/\s+/g, ' ');

const QUERIES = {
  open: inRepo(', $after: String', `pullRequests(states: [OPEN], first: 25, after: $after, orderBy: { field: CREATED_AT, direction: ASC }) { nodes { ${PULL} ${FILES} } ${PAGE} }`),
  recent: inRepo(', $after: String', `pullRequests(first: 100, after: $after, orderBy: { field: UPDATED_AT, direction: DESC }) { nodes { ${LIGHT} } ${PAGE} }`),
  files: inRepo(', $number: Int!, $after: String', `pullRequest(number: $number) { files(first: 100, after: $after) { nodes { path } ${PAGE} } }`),
  commits: inRepo(', $number: Int!, $after: String', `pullRequest(number: $number) { commits(first: 100, after: $after) { nodes { commit { oid } } ${PAGE} } }`),
  branches: inRepo(', $after: String', `refs(refPrefix: "refs/heads/", first: 100, after: $after) { nodes { name target { oid } } ${PAGE} }`),
  releases: inRepo('', 'releases(first: 50, orderBy: { field: CREATED_AT, direction: DESC }) { nodes { tagName isDraft publishedAt tagCommit { oid } } }'),
};
/** How many pull requests, and how many branch histories, one request asks for. */
const NUMBER_BATCH = 50;
const FILES_BATCH = 20;
const HISTORY_BATCH = 5;
const byNumbers = (count, withFiles) => {
  const each = Array.from({ length: count }, (_, i) => i);
  return inRepo(each.map((i) => `, $n${i}: Int!`).join(''), each.map((i) => `p${i}: pullRequest(number: $n${i}) { ${PULL}${withFiles ? ` ${FILES}` : ''} }`).join(' '));
};
const histories = (count) => {
  const each = Array.from({ length: count }, (_, i) => i);
  return inRepo(`, $since: GitTimestamp!${each.map((i) => `, $c${i}: GitObjectID!, $a${i}: String`).join('')}`,
    each.map((i) => `h${i}: object(oid: $c${i}) { ... on Commit { history(first: 100, since: $since, after: $a${i}) { nodes { oid message } ${PAGE} } } }`).join(' '));
};

/** The longest that one request, and by default a whole run, may take. */
const REQUEST_MS = 60000;
export const RUN_SECONDS = 300;

/** Run `gh` with an argument list, without a shell, for at most `timeout` ms. Returns its output, or the failure with whatever it printed. */
export function runGh(args, { timeout = REQUEST_MS } = {}) {
  if (process.env.IMPERIUM_PLAN_OFFLINE) return { ...err('gh is not started, because IMPERIUM_PLAN_OFFLINE is set'), stdout: '' };
  try {
    return ok(execFileSync(programPath('gh'), args, {
      encoding: 'utf8', maxBuffer: 256 * 1024 * 1024, timeout, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...gitEnv(), GH_PROMPT_DISABLED: '1', GH_NO_UPDATE_NOTIFIER: '1', NO_COLOR: '1' },
    }));
  } catch (e) {
    return { ...err(e.code === 'ENOENT' ? 'gh: not installed' : e.code === 'ETIMEDOUT' ? 'gh: no answer in time' : String(e.stderr || e.message)), stdout: String(e.stdout ?? '') };
  }
}

const failure = (kind, error) => ({ ...err(error), kind });
/** Turn what gh printed into one of a few causes, each with a sentence a person can act on. */
function explain(text) {
  if (/^gh: not installed/.test(text)) return failure('no-gh', 'the GitHub command line tool gh is not installed or not on PATH');
  if (/IMPERIUM_PLAN_OFFLINE/.test(text)) return failure('offline', 'GitHub is not asked, because IMPERIUM_PLAN_OFFLINE is set');
  if (/^gh: no answer in time/.test(text)) return failure('slow', `GitHub did not answer a request within ${REQUEST_MS / 1000} seconds`);
  if (/rate limit/i.test(text)) return failure('rate-limit', 'GitHub refused the request because of its rate limit; try again later');
  if (/could not resolve to a|HTTP 404|NOT_FOUND/i.test(text)) return failure('not-found', 'GitHub does not show this repository to the signed-in account');
  if (/gh auth login|HTTP 401|bad credentials/i.test(text)) return failure('sign-in', 'gh is not signed in to GitHub; run gh auth login');
  if (/error connecting|dial tcp|no such host|could not resolve host|connection (?:refused|reset)|network is|timeout|timed out|TLS handshake/i.test(text)) return failure('offline', 'GitHub could not be reached');
  return failure('failed', `GitHub gave an error: ${clean(text)}`);
}
/** Causes that would stop the next repository too, so asking again is pointless. */
export const stopsEverything = (kind) => ['no-gh', 'sign-in', 'offline', 'rate-limit', 'time'].includes(kind);

const sha = (v) => (typeof v === 'string' && SHA_RE.test(v) ? v : null);
const nodesOf = (connection) => (connection?.nodes ?? []).filter(Boolean);

/** One pull request as plain data. `files` and `commits` are null when they were not asked for; `more` holds the cursors of unread pages. */
function readPull(raw, repo) {
  const more = (c) => (c?.pageInfo?.hasNextPage ? c.pageInfo.endCursor : null);
  return {
    number: raw.number, title: clean(raw.title, 300), state: raw.state, draft: raw.isDraft === true,
    head: raw.headRefName, headSha: sha(raw.headRefOid), base: raw.baseRefName,
    fork: raw.isCrossRepository !== false, association: raw.authorAssociation ?? 'NONE',
    mergeCommit: raw.state === 'MERGED' ? sha(raw.mergeCommit?.oid) : null, mergedAt: raw.mergedAt ?? null, updatedAt: raw.updatedAt,
    checks: nodesOf(raw.last)[0]?.commit?.statusCheckRollup?.state ?? null,
    commits: raw.commits ? nodesOf(raw.commits).map((n) => sha(n.commit?.oid)).filter(Boolean) : null,
    files: raw.files ? nodesOf(raw.files).map((f) => f.path) : null, wholeRepo: raw.changedFiles > MAX_FILES,
    closes: nodesOf(raw.closingIssuesReferences).map((i) => `${i.repository?.nameWithOwner}#${i.number}`),
    reverts: revertClaims(repo.toLowerCase(), String(raw.title ?? ''), String(raw.body ?? '')),
    more: { files: more(raw.files), commits: more(raw.commits) },
  };
}

/**
 * The two ways to ask, each stopping before the hour's points or the time of the run run out. Reads the remaining points
 * first, free of charge. options: { seconds, clock (ms), onRequest(count) }
 */
function transport(run, { seconds = RUN_SECONDS, clock = Date.now, onRequest = () => {} }) {
  const left = {};
  const end = clock() + seconds * 1000;
  let journal = null;
  let count = 0;
  /** Send one request, again once when GitHub itself failed. The answer goes into the journal when `isGood`. */
  function send(args, isGood) {
    for (let tries = 1; ; tries += 1) {
      const rest = end - clock();
      if (rest <= 0) return failure('time', `the run reached its limit of ${seconds} seconds; run sync again to go on from here (or give --max-seconds)`);
      count += 1;
      const answer = run(args, { timeout: Math.max(1000, Math.min(REQUEST_MS, rest)) });
      onRequest(count);
      if (tries === 1 && !answer.ok && /HTTP 50[234]/.test(answer.error)) continue;
      if (isGood(answer)) journal?.put(args.join('\n'), answer.ok ? answer.value : answer.stdout);
      return answer;
    }
  }
  const replay = (args) => journal?.get(args.join('\n'));
  const spend = (pool) => (left[pool].remaining >= MIN_POINTS ? null
    : failure('rate-limit', `only ${left[pool].remaining} of this hour's GitHub requests are left (the tool keeps ${MIN_POINTS}); they return at ${left[pool].resetAt}`));

  function graphql(query, variables, { allowMissing = false } = {}) {
    const fields = Object.entries(variables).filter(([, v]) => v !== null && v !== undefined)
      .flatMap(([k, v]) => [typeof v === 'number' ? '-F' : '-f', `${k}=${v}`]);
    const args = ['api', 'graphql', '-f', `query=${query}`, ...fields];
    const errorsOf = (body) => (body.ok ? body.value?.errors ?? [] : []);
    const isUsable = (body) => body.ok && body.value?.data?.repository && (errorsOf(body).length === 0 || (allowMissing && errorsOf(body).every((e) => e.type === 'NOT_FOUND')));
    const parse = (text) => attempt(() => JSON.parse(text));
    const old = replay(args);
    if (old !== undefined && isUsable(parse(old))) return ok(parse(old).value.data.repository);
    const stop = spend('graphql');
    if (stop) return stop;
    const answer = send(args, (a) => isUsable(parse(a.ok ? a.value : a.stdout)));
    if (answer.kind) return answer;
    const body = parse(answer.ok ? answer.value : answer.stdout);
    const errors = errorsOf(body);
    if (!isUsable(body)) return explain(errors.length ? errors.map((e) => `${e.type ?? ''} ${e.message ?? ''}`).join('; ') : answer.ok ? 'an answer that cannot be read' : answer.error);
    const limit = body.value.data.rateLimit;
    left.graphql = limit ? { remaining: limit.remaining, resetAt: limit.resetAt } : { ...left.graphql, remaining: left.graphql.remaining - 1 };
    return ok(body.value.data.repository);
  }
  function rest(route, jq) {
    const args = ['api', route, '--jq', jq];
    const old = replay(args);
    if (old !== undefined) return attempt(() => JSON.parse(old));
    const stop = spend('core');
    if (stop) return stop;
    left.core.remaining -= 1;
    const answer = send(args, (a) => a.ok);
    if (answer.kind) return answer;
    if (!answer.ok) return explain(answer.error);
    const body = attempt(() => JSON.parse(answer.value));
    return body.ok ? body : explain('an answer that cannot be read');
  }
  /** Follow a connection from `after` until it ends or `done(nodes so far)` says so: { nodes, ended }. */
  function pages(query, variables, pick, { after = null, done = () => false } = {}) {
    const nodes = [];
    for (let cursor = after; ;) {
      const answer = graphql(query, { ...variables, after: cursor });
      if (!answer.ok) return answer;
      const connection = pick(answer.value);
      if (!connection) return failure('failed', 'GitHub no longer has a commit or pull request that it listed a moment ago; run sync again');
      nodes.push(...nodesOf(connection));
      if (!connection.pageInfo.hasNextPage) return ok({ nodes, ended: true });
      if (done(nodes)) return ok({ nodes, ended: false });
      cursor = connection.pageInfo.endCursor;
    }
  }

  const limit = send(['api', 'rate_limit'], () => false);
  if (limit.kind) return limit;
  if (!limit.ok) return explain(limit.error);
  const resources = attempt(() => JSON.parse(limit.value).resources);
  for (const pool of ['graphql', 'core']) {
    const found = resources.ok ? resources.value?.[pool] : null;
    if (!Number.isInteger(found?.remaining)) return explain('an answer that cannot be read');
    left[pool] = { remaining: found.remaining, resetAt: new Date(found.reset * 1000).toISOString() };
  }

  return ok({ graphql, rest, pages, requests: () => count, keepIn: (next) => { journal = next; } });
}

const names = (repo) => ({ owner: repo.split('/')[0], name: repo.split('/')[1] });
const pullsFrom = (repo) => (nodes) => nodes.map((n) => readPull(n, repo));

/**
 * Connect to GitHub. `run` takes an argument list for `gh` and returns a Result of its output. Every call of the client
 * returns a Result; a failed one has a `kind`. `keepIn(journal)` replays and keeps answers there; `requests()` counts.
 */
export function connect(run, options = {}) {
  const opened = transport(run, options);
  if (!opened.ok) return opened;
  const { graphql, rest, pages, requests, keepIn } = opened.value;
  return ok({
    requests,
    keepIn,
    /** Every open pull request, with the first page of its files. */
    openPulls(repo) {
      const read = pages(QUERIES.open, names(repo), (r) => r.pullRequests);
      return read.ok ? ok(pullsFrom(repo)(read.value.nodes)) : read;
    },
    /** Pull requests updated at or after `since` (null: any), newest first, about `min` to `max` of them: { pulls, complete }. */
    recentPulls(repo, since, { min, max }) {
      const passed = (nodes) => since === null || nodes.at(-1).updatedAt < since;
      const read = pages(QUERIES.recent, names(repo), (r) => r.pullRequests, { done: (nodes) => nodes.length >= max || (nodes.length >= min && passed(nodes)) });
      if (!read.ok) return read;
      const { nodes, ended } = read.value;
      return ok({ pulls: pullsFrom(repo)(nodes), complete: ended || passed(nodes) });
    },
    /** Pull requests by number. A number GitHub does not know as a pull request is left out. */
    pullsByNumber(repo, numbers, { files = false } = {}) {
      const pulls = [];
      const size = files ? FILES_BATCH : NUMBER_BATCH;
      for (let i = 0; i < numbers.length; i += size) {
        const batch = numbers.slice(i, i + size);
        const answer = graphql(byNumbers(batch.length, files), { ...names(repo), ...Object.fromEntries(batch.map((n, j) => [`n${j}`, n])) }, { allowMissing: true });
        if (!answer.ok) return answer;
        pulls.push(...pullsFrom(repo)(batch.map((_, j) => answer.value[`p${j}`]).filter(Boolean)));
      }
      return ok(pulls);
    },
    /** The pull request with the unread pages of its files or commits added. */
    completePull(repo, pull, what) {
      if (!pull.more[what]) return ok(pull);
      const enough = (nodes) => what === 'files' && nodes.length + 100 >= MAX_FILES;
      const read = pages(QUERIES[what], { ...names(repo), number: pull.number }, (r) => r.pullRequest?.[what], { after: pull.more[what], done: enough });
      if (!read.ok) return read;
      const extra = read.value.nodes.map((n) => (what === 'files' ? n.path : sha(n.commit?.oid))).filter(Boolean);
      return ok({ ...pull, [what]: [...pull[what], ...extra], wholeRepo: pull.wholeRepo || !read.value.ended, more: { ...pull.more, [what]: null } });
    },
    /** All branches with their newest commits: { name: sha }. */
    branches(repo) {
      const read = pages(QUERIES.branches, names(repo), (r) => r.refs, { done: (nodes) => nodes.length >= MAX_BRANCHES });
      if (!read.ok) return read;
      if (!read.value.ended) return failure('failed', `the repository has more than ${MAX_BRANCHES} branches`);
      return ok(Object.fromEntries(read.value.nodes.filter((n) => sha(n.target?.oid)).map((n) => [n.name, n.target.oid])));
    },
    /** Published releases, oldest first: [{ tag, sha, at }]. */
    releases(repo) {
      const answer = graphql(QUERIES.releases, names(repo));
      if (!answer.ok) return answer;
      const published = nodesOf(answer.value.releases).filter((r) => !r.isDraft && r.publishedAt && sha(r.tagCommit?.oid));
      return ok(published.map((r) => ({ tag: r.tagName, sha: r.tagCommit.oid, at: r.publishedAt })).sort((a, b) => (a.at < b.at ? -1 : 1)));
    },
    /** Commits from each tip back to a date, several branches per request: [{ commits: [{ sha, message }], complete }]. */
    histories(repo, tips, since, max) {
      const read = tips.map((tip) => ({ tip, commits: [], after: null, isOpen: true, complete: false }));
      for (let open = read; open.length; open = read.filter((h) => h.isOpen)) {
        const batch = open.slice(0, HISTORY_BATCH);
        const answer = graphql(histories(batch.length), { ...names(repo), since, ...Object.fromEntries(batch.flatMap((h, i) => [[`c${i}`, h.tip], [`a${i}`, h.after]])) });
        if (!answer.ok) return answer;
        for (const [i, h] of batch.entries()) {
          const page = answer.value[`h${i}`]?.history;
          if (!page) return failure('failed', 'GitHub no longer has a commit that it listed a moment ago; run sync again');
          h.commits.push(...nodesOf(page).map((n) => ({ sha: n.oid, message: String(n.message) })));
          h.complete = !page.pageInfo.hasNextPage;
          h.isOpen = !h.complete && h.commits.length < max;
          h.after = page.pageInfo.endCursor;
        }
      }
      return ok(read.map(({ commits, complete }) => ({ commits, complete })));
    },
    /** What `to` has beyond `from`: { forward, commits, complete }. `forward` is false when `from` is no ancestor of `to`. */
    advance(repo, from, to, max) {
      const commits = [];
      for (let page = 1; ; page += 1) {
        const read = rest(`repos/${repo}/compare/${from}...${to}?per_page=100&page=${page}`,
          '{status: .status, ahead: .ahead_by, commits: [.commits[] | {sha: .sha, message: .commit.message}]}');
        if (!read.ok) return read.kind === 'not-found' ? ok({ forward: false, commits: [], complete: false }) : read;
        const { status, ahead } = read.value;
        if (!['ahead', 'identical'].includes(status)) return ok({ forward: false, commits: [], complete: false });
        commits.push(...read.value.commits);
        if (commits.length >= ahead) return ok({ forward: true, commits, complete: true });
        if (read.value.commits.length === 0 || commits.length >= max) return ok({ forward: true, commits, complete: false });
      }
    },
    /** True when the commit is in the history that ends at `tip`. */
    contains(repo, commit, tip) {
      if (commit === tip) return ok(true);
      // Page 2 leaves out the list of changed files, which this question does not need.
      const read = rest(`repos/${repo}/compare/${commit}...${tip}?per_page=1&page=2`, '{status: .status}');
      if (!read.ok) return read.kind === 'not-found' ? ok(false) : read;
      return ok(['ahead', 'identical'].includes(read.value.status));
    },
  });
}

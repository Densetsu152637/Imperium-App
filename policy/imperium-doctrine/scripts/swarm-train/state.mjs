// The state folder of a swarm train run: one small JSON file per event, an event log for other runs, and exclusive
// claims. Nothing here is a source of truth about code: `status` checks every marker against Git.
import { execFileSync } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, isAbsolute, join, resolve } from 'node:path';

// The same names as the workflow's, so ids and branches match.
export const slug = (value) => String(value).toLowerCase().replace(/[^a-z0-9]+/g, '-');
export const SHA = /^[0-9a-f]{7,64}$/i;
/** Two ids of one commit, whether short or long. */
export const sameCommit = (x, y) => SHA.test(x || '') && SHA.test(y || '') && (x.startsWith(y) || y.startsWith(x));
export const gitIn = (repo) => (...args) => execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });

// swarm-train:paths:begin (the same text in workflows/swarm-roadmap.js)
/** A path of the plan as every comparison reads it: without "./" before or a slash after it, in small letters; '' when it cannot be read. */
export const planPath = (path) => {
  const plain = typeof path === 'string' ? path.replace(/^(\.\/)+/, '').replace(/\/+$/, '').toLowerCase() : '';
  // Brackets, @, +, $ and an inner space are in the real names of routes and packages; "$(" would run in a shell.
  return plain.split('/').every((part) => /^[a-z\d._()[\]@+$-]+( +[a-z\d._()[\]@+$-]+)*$/.test(part) && !part.endsWith('.') && !part.includes('$(')) ? plain : '';
};
/** Paths the plan names and no comparison can use: a backslash, a wildcard, an absolute path, "..". */
export const unreadablePaths = (nodes) => nodes.map((n) => ({ node: n.id, paths: (n.paths || []).filter((path) => !planPath(path)) })).filter((row) => row.paths.length);
// swarm-train:paths:end
// swarm-train:outside:begin (the same text in workflows/swarm-roadmap.js)
/**
 * Who alone can show an acceptance item true: 'manual' (a person), 'remote' (hosted CI or another machine), or '' for the
 * run itself. The item of the plan says it, by "manual:", "remote:", "[manual]" or "[remote]" at its start, or because it
 * is nothing but "CI green". No agent of the run can say it.
 */
export const outsideOf = (item) => /^\s*(?:\[(manual|remote)\]|(manual|remote):)\s/i.exec(item)?.slice(1).find(Boolean).toLowerCase() || (/^\s*CI (?:gate )?(?:is )?green(?: \([^()]*\))?\.?\s*$/i.test(item) ? 'remote' : '');
/** Those items of a forest, `check` in the words its builder answers. */
export const outsideItems = (nodes) => nodes.flatMap((n) => n.acceptance.map((item) => ({ check: n.forest ? `${n.id}: ${item}` : item, kind: outsideOf(item) }))).filter((x) => x.kind);
/** An answer without the number that some builders put before a check. */
export const unnumbered = (text) => String(text).replace(/^\s*\d+[.)]\s+/, '');
// swarm-train:outside:end
// swarm-train:root-only:begin (the same text in workflows/swarm-roadmap.js)
// Agent rules, CI, host and build settings, secrets and Git's own files steer or protect every forest. No plan path opens
// them by asking. train.md names the same kinds.
export const ROOT_ONLY = [/^\.(git[^/]*|claude|codex|circleci|buildkite)(\/|$)/, /(^|\/)(agents|claude)(\.[^/]*)?\.md$/, /(^|\/)\.env[^/]*(\/|$)/,
  /(^|\/)(jenkinsfile[^/]*|(azure|bitbucket)-pipelines\.ya?ml|\.travis\.yml|appveyor\.yml)$/, /(^|\/)(\.mcp\.json|\.npmrc|\.yarnrc[^/]*|\.pypirc|\.netrc|\.cargo\/[^/]+)$/,
  /(^|\/)(id_(rsa|dsa|ecdsa|ed25519)[^/]*|[^/]+\.(pem|key|p12|pfx|jks|keystore|crt|cer))$/];
// swarm-train:root-only:end
// swarm-train:document:begin (the same text in workflows/swarm-roadmap.js)
/** A Markdown file of the documentation, a changelog or a README, and none that may instruct an agent. */
export const isDocument = (path) => /(^|\/)((readme|changelog)[^/]*|(docs?|documentation|changelog\.d)\/.+)\.md$/.test(planPath(path)) && !/(^|\/)\.|agent|claude|codex|gemini|copilot|cursor|skill|rule|hook|workflow|command|prompt|instruction|memory/.test(planPath(path));
// swarm-train:document:end

/** What a range changed by its names in Git; a moved file counts with its old and its new name. */
export const changedFiles = (repo, from, to) => gitIn(repo)('diff', '--name-only', '--no-renames', '-z', `${from}...${to}`, '--').split('\0').filter(Boolean);
/**
 * The same for many ranges with one reading of Git: `key(from, to)` gives the files, or null for a range Git cannot read.
 * `from` has to lie in `to`, so that the two commits themselves can be compared.
 */
export function changedIn(repo, ranges) {
  const key = (from, to) => `${from}...${to}`;
  const wanted = [...new Map(ranges.map(([from, to]) => [key(from, to), [from, to]])).values()];
  const git = (lines, ...args) => execFileSync('git', ['-C', repo, ...args], { input: `${lines.join('\n')}\n`, encoding: 'utf8', maxBuffer: Infinity, stdio: ['pipe', 'pipe', 'ignore'] });
  const files = new Map();
  try {
    if (wanted.length) {
      const names = [...new Set(wanted.flat())];
      const ids = git(names.map((name) => `${name}^{commit}`), 'cat-file', '--batch-check=%(objectname) %(objecttype)').split('\n').map((line) => /^([0-9a-f]{40,64}) commit$/.exec(line)?.[1]);
      const idOf = new Map(names.map((name, i) => [name, ids[i]]));
      const known = wanted.filter(([from, to]) => idOf.get(from) && idOf.get(to));
      // A line "commit parent" compares the two; every answer starts with its commit, also one without a changed file.
      const words = known.length ? git(known.map(([from, to]) => `${idOf.get(to)} ${idOf.get(from)}`), 'diff-tree', '--stdin', '--always', '-r', '--name-only', '--no-renames', '-z').split('\0').slice(0, -1) : [];
      let at = 0;
      for (const [i, [from, to]] of known.entries()) {
        if (words[at++] !== idOf.get(to)) throw new Error('Git left a range out');
        const next = known[i + 1] && idOf.get(known[i + 1][1]);
        const start = at;
        while (at < words.length && words[at] !== next) at++;
        files.set(key(from, to), words.slice(start, at));
      }
      if (at !== words.length) throw new Error('Git answered more than was asked');
    }
  } catch { files.clear(); }
  return (from, to) => files.get(key(from, to)) || null;
}
/** More changed files than this are not listed: the change then counts as one of security files. */
export const MOST_FILES = 200;

/**
 * Which commit holds which in one repository, read from Git once: `holds(sha, ref)` answers as `git merge-base
 * --is-ancestor` does, and a commit or ref Git does not know is never held. `names` are the commits and refs of all
 * questions; a question about another one costs a Git call. `gap` says why a "no" may be wrong in this clone.
 */
export function ancestry(repo, names) {
  const git = gitIn(repo);
  const answers = new Map();
  const askGit = (sha, ref) => {
    const key = `${sha}\n${ref}`;
    if (!answers.has(key)) {
      let held = true;
      try { git('merge-base', '--is-ancestor', sha, ref); } catch { held = false; }
      answers.set(key, held);
    }
    return answers.get(key);
  };
  try {
    const { ids, reach } = readHistory(repo, names);
    const holds = (sha, ref) => (ids.has(sha) && ids.has(ref) ? Boolean(ids.get(sha) && ids.get(ref)) && reach(ids.get(ref), ids.get(sha)) : askGit(sha, ref));
    const shallow = git('rev-parse', '--is-shallow-repository').trim() === 'true';
    return { holds, gap: shallow ? `${repo} is a shallow clone: a commit that counts as not contained may lie behind its cut` : '' };
  } catch {
    return { holds: askGit, gap: `Git cannot read the whole history in ${repo}: objects are missing or damaged, so what it could not show counts as not contained` };
  }
}

function readHistory(repo, names) {
  const git = (input, ...args) => execFileSync('git', ['-C', repo, ...args], { input: `${input.join('\n')}\n`, encoding: 'utf8', maxBuffer: Infinity, stdio: ['pipe', 'pipe', 'ignore'] }).split('\n').slice(0, -1);
  // A name with a line break would shift every answer after it.
  const wanted = [...new Set(names)].filter((name) => typeof name === 'string' && name && !/[\0-\x1f]/.test(name));
  const look = (list) => (list.length ? git(list, 'cat-file', '--batch-check=%(objectname) %(objecttype)') : []).map((line) => /^([0-9a-f]{40,64}) (commit|tag)$/.exec(line) || []);
  const found = look(wanted);
  const tags = [...new Set(found.filter(([, , type]) => type === 'tag').map(([, id]) => id))];
  const peeled = new Map(look(tags.map((id) => `${id}^{commit}`)).map(([, id], i) => [tags[i], id || '']));
  if (found.length !== wanted.length || peeled.size !== tags.length) throw new Error('Git left a name out');
  const ids = new Map(found.map(([, id = ''], i) => [wanted[i], peeled.has(id) ? peeled.get(id) : id]));
  const tips = [...new Set(ids.values())].filter(Boolean);
  // Children come before their parents, so one pass down the list finds everything a commit holds, and nothing below the
  // last commit in question matters.
  const lines = tips.length ? git(tips, 'rev-list', '--topo-order', '--parents', '--stdin') : [];
  const place = new Map(lines.map((line, i) => [line.split(' ', 1)[0], i]));
  const last = tips.reduce((most, id) => Math.max(most, place.get(id)), -1);
  const parents = lines.slice(0, last + 1).map((line) => line.split(' ').slice(1).map((id) => place.get(id)));
  const reached = new Map();
  const reach = (from, to) => {
    if (!reached.has(from)) {
      const seen = new Uint8Array(last + 1);
      seen[place.get(from)] = 1;
      for (let i = place.get(from); i <= last; i++) if (seen[i]) for (const parent of parents[i]) if (parent <= last) seen[parent] = 1;
      reached.set(from, seen);
    }
    return reached.get(from)[place.get(to)] === 1;
  };
  return { ids, reach };
}

/** The folder: --state, or doctrine-swarm/<run> in the Git common folder of a checkout, which every worktree shares. */
export function stateFolder(options) {
  if (options.state) {
    if (!isAbsolute(options.state)) throw new Error('--state must be an absolute folder');
    return options.state;
  }
  if (!options['state-of'] || !options.run) throw new Error('give --state <dir>, or --state-of <checkout> and --run <name>');
  const checkout = resolve(options['state-of']);
  return join(resolve(checkout, gitIn(checkout)('rev-parse', '--git-common-dir').trim()), 'doctrine-swarm', slug(options.run));
}

// Windows refuses to replace, remove or open a file while another process has it open or replaces it, which lasts moments.
const BUSY = ['EPERM', 'EACCES', 'EBUSY'];
const patient = (act, ms = 5000) => {
  const until = Date.now() + ms;
  for (;;) {
    try { return act(); } catch (error) {
      if (!BUSY.includes(error.code) || Date.now() >= until) throw error;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5 + Math.random() * 30);
    }
  }
};

export function writeJson(path, value) {
  const fresh = `${path}.${process.pid}.tmp`;
  patient(() => writeFileSync(fresh, `${JSON.stringify(value)}\n`));
  try { patient(() => renameSync(fresh, path)); } catch (error) { rmSync(fresh, { force: true }); throw error; }
}

export function readJson(path) {
  // Windows PowerShell writes a redirected file with a byte order mark.
  try { return JSON.parse(patient(() => readFileSync(path, 'utf8'), 1000).replace(/^\uFEFF/, '')); } catch { return null; }
}

/** Every readable marker of a kind, by file name; the names of damaged ones go to `damaged`. */
export function readKind(state, kind, damaged = []) {
  const dir = join(state, kind);
  if (!existsSync(dir)) return [];
  return readdirSync(dir).filter((file) => file.endsWith('.json')).sort().flatMap((file) => {
    const value = readJson(join(dir, file));
    if (typeof value?.id === 'string') return [value];
    damaged.push(`${kind}/${file}`);
    return [];
  });
}

/**
 * What a builder left open by its built marker: checks answered with anything but yes, and what still needs a run. A
 * marker without answers proves no check, so all of them go to the join.
 */
export function leftOpen(marker) {
  const answers = Array.isArray(marker?.acceptance) ? marker.acceptance.filter((item) => item?.check) : [];
  return {
    unmet: answers.filter((item) => item.pass !== true).map((item) => String(item.check)),
    needsProof: [...(marker?.needsProof || []).map(String), ...(answers.length ? [] : [`every acceptance check of ${marker?.id}: its builder recorded no answers`])],
  };
}

/** Append one event. A short line in append mode is written whole, also with several writers. */
export function logEvent(state, event) {
  mkdirSync(state, { recursive: true });
  patient(() => appendFileSync(join(state, 'events.jsonl'), `${JSON.stringify({ at: new Date().toISOString(), ...event })}\n`));
}

export function readEvents(state) {
  const path = join(state, 'events.jsonl');
  if (!existsSync(path)) return [];
  // A line still being written has no newline yet and is read the next time.
  return readFileSync(path, 'utf8').split('\n').slice(0, -1).map((line) => { try { return JSON.parse(line); } catch { return {}; } });
}

/** Take `name` for `holder` unless somebody else has it: exactly one of several callers gets it. Returns the holder. */
export function claim(state, kind, name, holder, more = {}) {
  mkdirSync(join(state, kind), { recursive: true });
  const path = join(state, kind, `${slug(name)}.json`);
  try {
    patient(() => writeFileSync(path, `${JSON.stringify({ id: name, holder, at: new Date().toISOString(), ...more })}\n`, { flag: 'wx' }));
    return holder;
  } catch (error) {
    if (error.code !== 'EEXIST') throw error;
    // Another process may still be writing it; an unreadable claim belongs to somebody else.
    return readJson(path)?.holder ?? 'unknown';
  }
}

/** The earlier trains a run was started on, oldest first: [{ run, state, bases: { repository: head }, held: [forest] }]. */
export function chainOf(state) {
  const path = join(state, 'chain.json');
  if (!existsSync(path)) return [];
  const links = readJson(path)?.links;
  if (!Array.isArray(links) || !links.every((link) => link?.run && isAbsolute(link.state || '') && Array.isArray(link.held))) throw new Error(`the chain of earlier trains of ${basename(state)} is damaged (${path}): write it again with launch --after <state of the train before it>`);
  return links;
}

export const release = (state, kind, name) => patient(() => rmSync(join(state, kind, `${slug(name)}.json`), { force: true }));

/** Seconds since a file changed, or null: tells a stuck run from a slow one. */
export const ageOf = (path) => (existsSync(path) ? Math.round((Date.now() - statSync(path).mtimeMs) / 1000) : null);

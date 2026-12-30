// A builder that needs a file outside its forest's paths asks here and gets its answer at once. The event log is the
// marker and the lock: a request is one appended line, the lines have one order for every process, and what is granted
// follows from that order alone. So two forests never get one file, and an interruption or a resume loses nothing.
import { realpathSync, statSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { loadPlan } from './plan-review.mjs';
import { gitIn, isDocument, logEvent, planPath, readEvents, readKind, ROOT_ONLY, slug } from './state.mjs';

/** Files a forest may ask for before root has to look at its path list. */
export const ASK_LIMIT = 5;
const low = (value) => String(value ?? '').toLowerCase();
const overlaps = (x, y) => x === y || x.startsWith(`${y}/`) || y.startsWith(`${x}/`);

/** One relative file path in the plan's spelling, or why it is none. */
function fileIn(checkout, asked) {
  const path = String(asked || '').trim().replace(/\\/g, '/').replace(/^(\.\/)+/, '');
  if (!path || /[*?:"<>|\0-\x1f]/.test(path) || path.split('/').some((part) => !part || /[. ]$/.test(part))) {
    return { why: 'ask for one file by its path in the repository, never for a folder or a pattern' };
  }
  const root = realpathSync.native(gitIn(checkout)('rev-parse', '--show-toplevel').trim());
  let known = path;
  while (known !== '.' && !statSync(join(root, known), { throwIfNoEntry: false })) known = dirname(known);
  // A link would hide whose file it is.
  if (realpathSync.native(join(root, known)).toLowerCase() !== join(root, known).toLowerCase()) return { why: 'the path leads over a link: ask for the real file' };
  if (known === path && statSync(join(root, path)).isDirectory()) return { why: 'this is a folder: ask for one file in it' };
  if (known !== path && known !== '.' && !statSync(join(root, known)).isDirectory()) return { why: `${known} is a file, not a folder` };
  return { path };
}

/** The plan's own path in its repository, or '' when it lies in none. */
function placeOf(plan) {
  const folder = statSync(plan).isDirectory();
  try { return low(`${gitIn(folder ? plan : dirname(plan))('rev-parse', '--show-prefix').trim()}${folder ? '' : basename(plan)}`); } catch { return ''; }
}

/** Who owns the path by the plan: { own }, { owner, why }, or nothing. Finished forests of this run still own theirs. */
function ownerOf(state, { plan, forest, path, rootOnly, generated }) {
  if (!plan) return { owner: '', why: 'the run has no plan to look the owner up in' };
  const built = new Set(readKind(state, 'built').map((entry) => entry.id));
  const nameOf = (n) => n.forest || n.id;
  const nodes = loadPlan(plan).nodes.filter((n) => n.status !== 'done' || built.has(nameOf(n)));
  const mine = nodes.filter((n) => nameOf(n) === forest);
  if (!mine.length) throw new Error(`the plan has no open forest ${forest}`);
  // A node without a repository may belong to any: only two different names are two repositories.
  const here = nodes.filter((n) => !n.repo || !mine[0].repo || low(n.repo) === low(mine[0].repo));
  const holds = (n) => (n.paths || []).some((entry) => {
    // A pattern owns the folder it starts in.
    const own = planPath(entry) || low(entry).replace(/^(\.\/)+/, '').replace(/[*?{].*$/, '').replace(/\/+$/, '');
    return own && overlaps(own, low(path));
  });
  if (mine.some((n) => (n.paths || []).some((entry) => [entry, planPath(entry)].some((own) => own && (low(path) === low(own) || low(path).startsWith(`${low(own).replace(/\/+$/, '')}/`)))))) return { own: true, why: 'it is in the path list already' };
  const wanted = [placeOf(plan), ...String(rootOnly || '').split(',')].map((entry) => planPath(String(entry).trim()) || low(entry).trim().replace(/\/+$/, '')).filter(Boolean);
  if (ROOT_ONLY.some((rule) => rule.test(low(path))) || wanted.some((entry) => overlaps(entry, low(path)))) return { owner: 'root', why: 'only root changes this file' };
  // Every forest that adds a package changes a lock file, so nobody owns it.
  if (String(generated || '').split(',').map((entry) => planPath(entry.trim()) || low(entry).trim()).some((entry) => entry && (low(path) === entry || (!entry.includes('/') && low(path).endsWith(`/${entry}`))))) return { own: true, why: 'a tool writes it: commit what the tool changed, never by hand' };
  const others = here.filter((n) => nameOf(n) !== forest && holds(n));
  const other = others.find((n) => n.security !== false) || others[0];
  if (other) return { owner: nameOf(other), why: `it belongs to ${nameOf(other)}${other.security === false ? '' : ', a security forest'}` };
  if (here.some((n) => (n.hooks || []).some((entry) => low(entry) === low(path)))) return { owner: 'root', why: 'forests add hook lines to this file; a larger change needs root' };
  return { repo: low(mine[0].repo) };
}

/**
 * Every request with its answer, in order: { id, forest, path, reason, line, granted, owner, why }. `owner` is a forest, `root`,
 * or empty when nobody owns the file. Asking again changes nothing after a grant; a refusal is judged anew.
 */
export function askedPaths(state, { for: only } = {}) {
  const rows = new Map();
  const countOf = new Map();
  for (const event of readEvents(state)) {
    if (event.kind !== 'ask') continue;
    const key = `${event.id}\n${low(event.path)}`;
    const old = rows.get(key);
    if (old?.granted) continue;
    if (!old) countOf.set(event.id, (countOf.get(event.id) || 0) + 1);
    const granted = [...rows.values()].filter((row) => row.granted);
    const rival = granted.find((row) => row.forest !== event.id && (!row.repo || !event.repo || row.repo === event.repo) && overlaps(low(row.path), low(event.path)));
    const refusal = event.why ? { owner: event.owner || '', why: event.why }
      : rival ? { owner: rival.forest, why: `it was granted to ${rival.forest}` }
        : granted.filter((row) => row.forest === event.id).length >= ASK_LIMIT ? { owner: '', why: `${ASK_LIMIT} files were granted already: the path list of the plan is wrong, root has to look at it`, limit: true } : null;
    rows.set(key, { id: old?.id || `path-${slug(event.id)}-${countOf.get(event.id)}`, forest: event.id, path: event.path, reason: event.reason, ...(event.line ? { line: event.line } : {}), granted: !refusal, ...(refusal || { owner: event.id, why: '' }), repo: event.repo });
  }
  const wanted = String(only || '').split(',').filter(Boolean);
  return [...rows.values()].filter((row) => !wanted.length || wanted.includes(row.forest)).map(({ repo, ...row }) => row);
}

export function askPath(state, { path: asked, forest, reason, line, checkout, plan, runner, 'root-only': rootOnly, generated }) {
  if (!forest || !checkout || !String(reason || '').trim()) throw new Error('ask <path> needs --forest, --checkout and --reason');
  const wanted = String(line ?? '').trim();
  if (/[\r\n]/.test(wanted) || wanted.length > 300) throw new Error('--line takes one line of at most 300 characters');
  const { path, why } = fileIn(checkout, asked);
  if (!path) return { granted: false, path: asked, why };
  const { own, ...found } = ownerOf(state, { plan, forest, path, rootOnly, generated });
  if (own) return { granted: true, path, why: found.why };
  // Appended whole and read back: a request that stands before this one has the file.
  logEvent(state, { kind: 'ask', id: forest, path, reason: String(reason).trim().slice(0, 400), ...(wanted && isDocument(path) ? { line: wanted } : {}), ...found, runner: String(runner || 1) });
  const { id, ...answer } = askedPaths(state, { for: forest }).find((row) => low(row.path) === low(path));
  return wanted && !answer.granted && !answer.line ? { ...answer, why: `${answer.why}; --line is only for a line of documentation (a Markdown file of the documentation, a changelog or a README)` } : answer;
}

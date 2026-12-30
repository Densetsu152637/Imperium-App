// The undo of a forest: one patch against its commit that switches off what its guarded tests prove. The builder writes it,
// this command checks and keeps it, and a join takes the change out with it, builds once and sees every test fail.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { changedFiles, planPath, readJson, readKind, SHA, slug, writeJson } from './state.mjs';

const TEST_FILE = /(^|\/)(tests?|__tests__|specs?|testdata|fixtures|snapshots|benches)(\/|$)|[._-](test|tests|spec|snap)\.[^/]*$|(^|\/)(test_[^/]*|conftest)\.[^/]*$/i;
const said = (error) => String(error.stderr || error.message).trim().split('\n').slice(0, 12).join('\n').slice(0, 1200);
const git = (checkout, args, more = {}) => execFileSync('git', ['-C', checkout, ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], ...more });
const patchOf = (state, key) => join(state, 'undo', `${key}.patch`);

/** The old line numbers that a patch changes, by file. */
function changedLines(text) {
  const lines = new Map();
  let file = '';
  let at = 0;
  for (const line of text.split('\n')) {
    const hunk = /^@@ -(\d+)(?:,\d+)? \+/.exec(line);
    if (hunk) at = Number(hunk[1]);
    else if (line.startsWith('--- ')) { file = line.slice(4).replace(/^a\//, '').trim(); lines.set(file, []); at = 0; }
    else if (at && /^[-+]/.test(line)) { lines.get(file).push(at); if (line[0] === '-') at++; }
    else if (at && line[0] === ' ') at++;
  }
  return lines;
}

/** Keep the undo of `unit` for the named tests, or refuse it with what is wrong; the answer goes into the builder's reply. */
export function recordUndo(state, unit, { checkout, sha, base, paths = '', patch, 'for-test': tests, run }) {
  const wrong = (why) => new Error(`undo of ${unit}: ${why}`);
  if (!unit || !checkout || !patch || !SHA.test(sha || '')) throw wrong('give --checkout, --sha <your last commit> and --patch <file>');
  if (!tests?.length || !run?.trim() || /[\r\n]/.test(run)) throw wrong('give --for-test <id> for each test, and --run <one line that runs just these tests>');
  const text = readFileSync(patch, 'utf8').replace(/^\uFEFF/, '').replace(/\r\n/g, '\n');
  if (/^(new file|deleted file|rename |copy |GIT binary|Binary files|new mode)/m.test(text)) throw wrong('it may only change lines of files that exist');
  const lines = changedLines(text);
  const files = [...lines.keys()];
  if (!files.length) throw wrong('it changes nothing');
  const index = mkdtempSync(join(tmpdir(), 'swarm-undo-'));
  try {
    const env = { ...process.env, GIT_INDEX_FILE: join(index, 'index') };
    git(checkout, ['read-tree', sha], { env });
    git(checkout, ['apply', '--cached', '--check', '-'], { env, input: text, stdio: ['pipe', 'pipe', 'pipe'] });
  } catch (error) { throw wrong(`it does not apply to ${sha}: ${said(error)}`); } finally { rmSync(index, { recursive: true, force: true }); }
  const own = base ? changedFiles(checkout, base, sha) : [];
  const scopes = String(paths).split(',').map((path) => planPath(path.trim())).filter(Boolean);
  for (const file of files) {
    if (TEST_FILE.test(file)) throw wrong(`${file} is a test file: take out the guarded change, never the test`);
    if (!own.includes(file) && !scopes.some((path) => file.toLowerCase() === path || file.toLowerCase().startsWith(`${path}/`))) throw wrong(`${file} is no file of this forest`);
    // Rust keeps its unit tests at the end of the file they test.
    const tested = git(checkout, ['show', `${sha}:${file}`]).split('\n').findIndex((line) => /^\s*#\[cfg\(test\)\]/.test(line));
    if (tested >= 0 && lines.get(file).some((at) => at > tested)) throw wrong(`it changes the test module of ${file}: take out the guarded change, never the test`);
  }
  const key = `${slug(unit)}-${sha.slice(0, 7)}-${createHash('sha256').update(`${text}\n${tests.join('\n')}\n${run}`).digest('hex').slice(0, 6)}`;
  mkdirSync(join(state, 'undo'), { recursive: true });
  writeFileSync(patchOf(state, key), text);
  const undo = { id: key, unit, sha, tests: [...new Set(tests)], files, run: run.trim(), at: new Date().toISOString() };
  writeJson(join(state, 'undo', `${key}.json`), undo);
  return undo;
}

/** Every undo of a run, the latest last. */
export const undosOf = (state) => readKind(state, 'undo').sort((x, y) => (x.at < y.at ? -1 : x.at > y.at ? 1 : 0));

const named = (state, keys) => String(keys || '').split(',').filter(Boolean).map((key) => {
  const undo = readKind(state, 'undo').find((entry) => entry.id === key);
  if (!undo) throw new Error(`no undo ${key}`);
  return undo;
});
const changed = (checkout, files = []) => git(checkout, ['status', '--porcelain', '--untracked-files=no', ...(files.length ? ['--', ...files] : [])]).trim();
const headOf = (checkout) => git(checkout, ['rev-parse', 'HEAD']).trim();
const takenOut = (state, repo) => join(state, 'undone', `${slug(repo || 'train')}.json`);
/** Whether the changes of a train are taken out right now: nothing of it may be recorded then. */
export const isTakenOut = (state, repo) => readJson(takenOut(state, repo)) !== null;

/** Take the changes of these undos out of a clean checkout, all or none. */
export function undoOn(state, keys, { checkout, 'repo-name': repo }) {
  const undos = named(state, keys);
  if (!checkout || !undos.length) throw new Error('undo-on <undo,undo> --checkout <worktree of the train> --repo-name <repository>');
  if (isTakenOut(state, repo)) throw new Error('the undo before this one is still applied: run undo-off first');
  if (changed(checkout)) throw new Error(`${checkout} has changes: commit or remove them first`);
  // Written first, so that whoever comes after a merger that died here puts everything back.
  mkdirSync(join(state, 'undone'), { recursive: true });
  writeJson(takenOut(state, repo), { id: slug(repo || 'train'), checkout, head: headOf(checkout), files: [...new Set(undos.flatMap((undo) => undo.files))] });
  for (const undo of undos) {
    // Commits of other forests may have moved the lines; Git then merges with the files the undo was made on.
    try { git(checkout, ['apply', '--3way', patchOf(state, undo.id)]); } catch (error) {
      undoOff(state, { 'repo-name': repo });
      return { applied: false, undo: undo.id, message: said(error) };
    }
  }
  // Out of the index, so that a plain commit does not take it along.
  git(checkout, ['reset', '-q']);
  return { applied: true, undos: undos.map((undo) => undo.id) };
}

/** Put back what the last undo-on took out; without one it changes nothing. */
export function undoOff(state, { 'repo-name': repo }) {
  const record = readJson(takenOut(state, repo));
  if (!record) return { clean: true };
  const { checkout, files, head } = record;
  const now = headOf(checkout);
  // A commit made meanwhile may hold the switched-off code; only a tree equal to the one before is known to be whole.
  if (head && now !== head && git(checkout, ['rev-parse', 'HEAD^{tree}']) !== git(checkout, ['rev-parse', `${head}^{tree}`])) {
    const made = git(checkout, ['log', '--format=%h %s', `${head}..${now}`]).trim().split('\n').slice(0, 5).join('; ');
    throw new Error(`${checkout} moved from ${head} while a change was taken out, so these commits may lack guarded code: ${made || now}. No join is recorded until they are taken back: run git checkout HEAD -- ${files.map((file) => `"${file}"`).join(' ')}, then git revert --no-edit ${head}..HEAD (a merge commit with -m 1), then undo-off again; make what else they held anew afterwards`);
  }
  git(checkout, ['checkout', 'HEAD', '--', ...files]);
  if (changed(checkout, files)) throw new Error(`${checkout} still differs in ${files.join(', ')}`);
  rmSync(takenOut(state, repo));
  return { clean: true };
}

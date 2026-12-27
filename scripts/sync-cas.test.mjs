import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';

import { checkCopy, checkTag, sync } from './sync-cas.mjs';

const CAS = 'plugins/imperium-cas/tools/cas';

function put(root, path, text) {
  mkdirSync(dirname(join(root, path)), { recursive: true });
  writeFileSync(join(root, path), text);
}

// A source repository with a tag, and an empty tree that has taken the copy from it.
function taken(t) {
  const temp = mkdtempSync(join(tmpdir(), 'sync-cas-test-'));
  t.after(() => rmSync(temp, { recursive: true, force: true }));
  const source = join(temp, 'source');
  const root = join(temp, 'root');
  put(source, `${CAS}/pyproject.toml`, '[project]\n');
  put(source, `${CAS}/src/imperium_cas/cli.py`, 'x = 1\n');
  put(source, `${CAS}/README.md`, 'not copied\n');
  const git = (...args) =>
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t.invalid', ...args], {
      cwd: source,
    });
  git('init', '--quiet');
  git('config', 'core.autocrlf', 'false');
  git('add', '.');
  git('commit', '--quiet', '-m', 'one');
  git('tag', 'v1.0.0');
  put(root, 'sidecars/cas/src/imperium_cas/server.py', 'old\n');
  sync(root, 'v1.0.0', source);
  return { source, root };
}

const problems = (root) => checkCopy(root).join('\n');

test('takes only the package and its project files', (t) => {
  const { source, root } = taken(t);
  const lock = JSON.parse(readFileSync(join(root, 'sidecars/cas.lock.json'), 'utf8'));
  assert.deepEqual(Object.keys(lock.files), ['pyproject.toml', 'src/imperium_cas/cli.py']);
  assert.deepEqual(checkCopy(root), []);
  assert.deepEqual(checkTag(root, source), []);
});

test('a changed byte fails', (t) => {
  const { root } = taken(t);
  appendFileSync(join(root, 'sidecars/cas/src/imperium_cas/cli.py'), ' ');
  assert.match(problems(root), /cli\.py: differs from the pin/);
});

test('an added and a missing file fail; the environment and caches do not count', (t) => {
  const { root } = taken(t);
  put(root, 'sidecars/cas/.venv/pyvenv.cfg', '');
  put(root, 'sidecars/cas/src/imperium_cas/__pycache__/cli.pyc', '');
  assert.deepEqual(checkCopy(root), []);
  put(root, 'sidecars/cas/src/imperium_cas/extra.py', '');
  rmSync(join(root, 'sidecars/cas/pyproject.toml'));
  assert.match(problems(root), /extra\.py: not in the pin list/);
  assert.match(problems(root), /pyproject\.toml: missing/);
});

test('a lock edited to match an edited copy fails against the tag', (t) => {
  const { source, root } = taken(t);
  const path = join(root, 'sidecars/cas.lock.json');
  const lock = JSON.parse(readFileSync(path, 'utf8'));
  delete lock.files['pyproject.toml'];
  writeFileSync(path, JSON.stringify(lock));
  assert.match(checkTag(root, source).join('\n'), /pyproject\.toml: the pin differs/);
});

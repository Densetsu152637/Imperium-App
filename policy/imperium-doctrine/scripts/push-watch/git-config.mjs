// Reading and replacing the user's global Git configuration file, with Git itself as the judge of its content.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/** Git's release notes: hook commands in configuration files arrived with 2.54.0. */
export const NEEDED_GIT = '2.54';

/** An expected problem that ends the command with a message; nothing was changed. */
export class SetupError extends Error {}

export function git(...args) {
  const run = spawnSync('git', args, { cwd: os.homedir(), encoding: 'latin1', timeout: 10_000, windowsHide: true });
  if (run.error) throw new SetupError(`Git could not be started: ${run.error.message}`);
  return { ok: run.status === 0, out: run.stdout, error: run.stderr.trim() };
}

export const gitVersion = () => git('--version').out.replace(/^git version /, '').trim();

export function runsConfiguredHooks(version) {
  const [major, minor] = version.split('.').map(Number);
  const [neededMajor, neededMinor] = NEEDED_GIT.split('.').map(Number);
  return major > neededMajor || (major === neededMajor && minor >= neededMinor);
}

/** The file `git config --global` writes to: the last existing one Git reads, else the last one it would read. */
export function globalConfigFile() {
  const files = Buffer.from(git('var', 'GIT_CONFIG_GLOBAL').out, 'latin1').toString('utf8').split('\n').filter(Boolean);
  const file = files.filter((name) => fs.existsSync(name)).at(-1) ?? files.at(-1);
  if (!file) throw new SetupError('Git names no global configuration file.');
  // A linked file (a dotfiles folder) is replaced where it really lies, so the link stays.
  const real = fs.existsSync(file) ? fs.realpathSync(file) : path.resolve(file);
  if (fs.existsSync(real) && !fs.statSync(real).isFile()) throw new SetupError(`${file} is not an ordinary file.`);
  return real;
}

export const readText = (file) => (fs.existsSync(file) ? fs.readFileSync(file, 'latin1') : '');

/** Every setting of one file in order, without following includes. */
export function listSettings(file) {
  if (!fs.existsSync(file)) return [];
  const listed = git('config', '--file', file, '--no-includes', '--list', '-z');
  if (!listed.ok) throw new SetupError(`Git cannot read ${file}: ${listed.error}`);
  return listed.out.split('\0').filter(Boolean);
}

/** Move a file over another, trying again for a moment while another program holds it open (Windows). */
export function replaceFile(from, to) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return fs.renameSync(from, to);
    } catch (error) {
      if (attempt === 10 || !['EPERM', 'EBUSY', 'EACCES'].includes(error.code)) throw error;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
    }
  }
}

/**
 * Change one configuration file the way Git does: through `<file>.lock`, renamed over the file, so that a reader sees
 * the old or the new content and never half of one. Before the rename Git reads the new content, and its settings must
 * be exactly `expect(old settings)`.
 * @param {string} file
 * @param {(text: string) => string|null} edit null removes the file
 * @param {(settings: string[]) => string[]} expect
 */
export function changeConfig(file, edit, expect) {
  const lock = `${file}.lock`;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const mode = fs.statSync(file, { throwIfNoEntry: false })?.mode;
  let handle;
  try {
    handle = fs.openSync(lock, 'wx', mode ?? 0o644);
  } catch (error) {
    if (error.code !== 'EEXIST') throw error;
    throw new SetupError(`${lock} exists: another program is changing the Git configuration, or was interrupted. Try again.`);
  }
  let lockIsOurs = true;
  try {
    if (mode !== undefined) fs.fchmodSync(handle, mode);
    const text = edit(readText(file));
    fs.writeFileSync(handle, Buffer.from(text ?? '', 'latin1'));
    fs.fsyncSync(handle);
    fs.closeSync(handle);
    handle = undefined;
    if (JSON.stringify(listSettings(lock)) !== JSON.stringify(expect(listSettings(file)))) {
      throw new SetupError(`The change to ${file} would alter other settings, so it was not made.`);
    }
    if (text === null) {
      fs.rmSync(file, { force: true });
    } else {
      replaceFile(lock, file);
      lockIsOurs = false;
    }
  } finally {
    if (handle !== undefined) fs.closeSync(handle);
    if (lockIsOurs) fs.rmSync(lock, { force: true });
  }
}

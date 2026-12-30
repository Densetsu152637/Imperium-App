// Installing, checking and removing the push watch. The hook files are copied out of the plugin into its data folder:
// that path stays the same when the plugin is updated, and an update never changes the hook until install is run again.
import fs from 'node:fs';
import path from 'node:path';
import { HOOK_NAME, addEntry, entrySettings, launcherOf, removeEntry, renderEntry } from './config-entry.mjs';
import {
  NEEDED_GIT, SetupError, changeConfig, git, gitVersion, globalConfigFile, listSettings, readText, replaceFile, runsConfiguredHooks,
} from './git-config.mjs';

const SOURCE = path.join(import.meta.dirname, 'hook');
const slashes = (file) => file.replace(/\\/g, '/');
const REMOVE_BY_HAND = `git config --global --remove-section hook.${HOOK_NAME}`;
const LAUNCHER = path.join('hook', 'launch.sh');

/** Every place the push watch uses, below the plugin's data folder. */
export function places(dataFolder) {
  const root = path.join(path.resolve(dataFolder), 'push-watch');
  return {
    root,
    hook: path.join(root, 'hook'),
    record: path.join(root, 'install.json'),
    log: path.join(root, 'log'),
    launcher: slashes(path.join(root, LAUNCHER)),
  };
}

/** The files install writes, as `[target, content]`. A checkout may have given them Windows line ends, which sh cannot read. */
function hookFiles(at) {
  const copies = fs.readdirSync(SOURCE).sort()
    .map((name) => [path.join(at.hook, name), fs.readFileSync(path.join(SOURCE, name), 'utf8').replace(/\r\n/g, '\n')]);
  return [...copies, [path.join(at.hook, 'node-path'), `${slashes(process.execPath)}\n`]];
}

function writeWhole(file, content) {
  const draft = `${file}.${process.pid}.new`;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  try {
    fs.writeFileSync(draft, content, { flush: true });
    replaceFile(draft, file);
  } finally {
    fs.rmSync(draft, { force: true });
  }
}

function readRecord(at) {
  try {
    return JSON.parse(fs.readFileSync(at.record, 'utf8'));
  } catch {
    return null;
  }
}

/** False also for a file that may not be read. */
function isCurrent([file, content]) {
  try {
    return fs.readFileSync(file, 'utf8') === content;
  } catch {
    return false;
  }
}

function hasEntry(file, at) {
  const settings = listSettings(file);
  return entrySettings(at.launcher).every((setting) => settings.includes(setting));
}

/**
 * Every definition of the hook that Git reads, from whatever file and for whatever data folder; the last one counts.
 * @returns {{file: string, starts: string, folder: string|null}[]} `folder` is the data folder of a push watch
 */
function hookDefinitions() {
  const listed = Buffer.from(git('config', '--includes', '--show-origin', '-z', '--get-all', `hook.${HOOK_NAME}.command`).out, 'latin1');
  const fields = listed.toString('utf8').split('\0').slice(0, -1);
  return Array.from({ length: fields.length / 2 }, (_, i) => {
    const command = fields[2 * i + 1];
    const launcher = launcherOf(command);
    const isOurs = launcher?.endsWith('/push-watch/hook/launch.sh') ?? false;
    return { file: fields[2 * i].replace(/^file:/, ''), starts: launcher ?? command, folder: isOurs ? path.posix.join(launcher, '../../..') : null };
  });
}

const isSwitchedOff = () => [HOOK_NAME, 'pre-push']
  .some((name) => git('config', '--includes', '--type=bool', '--get', `hook.${name}.enabled`).out.trim() === 'false');

/** Definitions that another data folder or a hand left behind, as text that says how to take them out. */
function describeDefinitions(definitions) {
  const state = isSwitchedOff() ? 'still there, but switched off' : 'still active';
  return definitions.flatMap(({ file, starts, folder }) => [
    `The hook ${HOOK_NAME} is ${state}: ${file} defines it, and it starts ${starts}`,
    folder ? `To take it out, run undo with DOCTRINE_DATA_DIR set to ${folder}, or: ${REMOVE_BY_HAND}` : 'It is not an entry that install wrote; take it out of that file by hand.',
  ]);
}

/** What install would do, or has done, without changing anything. */
export function survey(dataFolder) {
  const at = places(dataFolder);
  const configFile = globalConfigFile();
  const files = hookFiles(at);
  const version = gitVersion();
  const definitions = hookDefinitions();
  return {
    at,
    record: readRecord(at),
    configFile,
    entry: renderEntry(at.launcher),
    fileNames: files.map(([file]) => file),
    installed: hasEntry(configFile, at),
    filesCurrent: files.every(isCurrent),
    active: definitions.at(-1)?.starts === at.launcher && !isSwitchedOff(),
    others: describeDefinitions(definitions.filter(({ starts }) => starts !== at.launcher)),
    version,
    versionFits: runsConfiguredHooks(version),
  };
}

export function install(dataFolder) {
  const { at, record, configFile, installed, others, version, versionFits } = survey(dataFolder);
  if (!versionFits) throw new SetupError(`Git ${NEEDED_GIT} or newer is needed for hooks from the configuration; this is Git ${version}.`);
  if (/[\r\n]/.test(at.root)) throw new SetupError('The data folder has a line break in its name.');
  if (others.length) throw new SetupError(others.join('\n'));
  if (record && record.configFile !== configFile && hasEntry(record.configFile, at)) {
    throw new SetupError(`The push watch is installed in ${record.configFile}, but Git now uses ${configFile}. Run undo first.`);
  }
  // The entry comes last: an interruption before it leaves files that nothing uses.
  for (const [file, content] of hookFiles(at)) writeWhole(file, content);
  if (installed) return { configFile, changedConfig: false };
  const before = readText(configFile);
  writeWhole(at.record, `${JSON.stringify({
    configFile, created: !fs.existsSync(configFile), addedNewline: addEntry(before, at.launcher).addedNewline,
  }, null, 2)}\n`);
  changeConfig(configFile, (text) => addEntry(text, at.launcher).text, (settings) => [...settings, ...entrySettings(at.launcher)]);
  return { configFile, changedConfig: true };
}

function takeOutEntry(configFile, at, record) {
  const ours = entrySettings(at.launcher);
  // Git stops with an error at a hook that has an event and no command, so no such line may stay behind.
  const isDefinition = (setting) => ['command', 'event'].some((key) => setting.startsWith(`hook.${HOOK_NAME}.${key}\n`));
  if (listSettings(configFile).filter(isDefinition).length !== ours.length) {
    throw new SetupError(`${configFile} holds further command or event lines for the hook ${HOOK_NAME}. Take the hook out yourself: ${REMOVE_BY_HAND}`);
  }
  changeConfig(configFile, (text) => {
    const rest = removeEntry(text, at.launcher, record?.addedNewline ?? false);
    if (rest === null) throw new SetupError(`The entry in ${configFile} was rewritten by hand. Take the hook out yourself: ${REMOVE_BY_HAND}`);
    return rest === '' && record?.created ? null : rest;
  }, (settings) => settings.filter((setting) => !ours.includes(setting)));
}

/** Remove the hook files and return those that could not be removed. */
function removeFiles(at) {
  return [at.hook, at.record].filter((place) => {
    try {
      fs.rmSync(place, { recursive: true, force: true, maxRetries: 5 });
      return false;
    } catch {
      return true;
    }
  });
}

/** Take the entry out of the configuration first, then remove the hook files. The log stays. */
export function undo(dataFolder) {
  const at = places(dataFolder);
  const record = readRecord(at);
  const configFile = record?.configFile ?? globalConfigFile();
  const present = hasEntry(configFile, at);
  if (present) takeOutEntry(configFile, at, record);
  const remaining = hookDefinitions();
  const usesOurFiles = remaining.some(({ starts }) => starts === at.launcher);
  return { configFile, changedConfig: present, stillDefined: describeDefinitions(remaining), leftFiles: usesOurFiles ? [] : removeFiles(at), log: at.log };
}

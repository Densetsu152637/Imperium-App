// The one entry in the user's global Git configuration, as text operations. The entry is the whole hook definition: Git
// reads no other file for it, so nothing that happens to the watch's own files can keep Git from reading its
// configuration. Text is handled as latin1, one character per byte, so that every byte the user wrote survives.

export const HOOK_NAME = 'doctrine-push-watch';
const HEADER = `[hook "${HOOK_NAME}"]`;

const toBytes = (text) => Buffer.from(text, 'utf8').toString('latin1');
const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** A value in Git's configuration syntax. */
const quoteValue = (value) => `"${value.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;

/** The command Git runs: nothing unless Claude started the process, nothing when the launcher is gone, and never a failure. */
function hookCommand(launcher) {
  const quoted = `'${launcher.replace(/'/g, `'\\''`)}'`;
  return `f() { if [ -n "$CLAUDECODE" ] && [ -f ${quoted} ]; then sh ${quoted} "$@" >/dev/null 2>&1; fi; :; }; f`;
}

/** The launcher that a command of the push watch starts, or null when the command is not one of ours. */
export function launcherOf(command) {
  const launcher = / && \[ -f '(.*)' \]; then sh /.exec(command)?.[1].replace(/'\\''/g, "'");
  return launcher !== undefined && hookCommand(launcher) === command ? launcher : null;
}

/** What install adds, exactly. */
export const renderEntry = (launcher) => `${HEADER}\n\tcommand = ${quoteValue(hookCommand(launcher))}\n\tevent = pre-push\n`;

/** The same as the settings Git lists, `name\nvalue` each. */
export const entrySettings = (launcher) => [`hook.${HOOK_NAME}.command\n${toBytes(hookCommand(launcher))}`, `hook.${HOOK_NAME}.event\npre-push`];

/** @returns {{text: string, addedNewline: boolean}} the text with the entry at its end */
export function addEntry(text, launcher) {
  const addedNewline = text !== '' && !text.endsWith('\n');
  return { text: `${text}${addedNewline ? '\n' : ''}${toBytes(renderEntry(launcher))}`, addedNewline };
}

/** True when what follows still belongs to the section above it, for example an `enabled` line Git put there. */
function continuesSection(rest) {
  const next = rest.split('\n').map((line) => line.trim()).find((line) => line !== '' && !/^[#;]/.test(line));
  return next !== undefined && !next.startsWith('[');
}

/**
 * Take the entry out. Lines that others added to the same section keep their header.
 * @param {string} text
 * @param {string} launcher
 * @param {boolean} addedNewline whether install had to end the user's last line first
 * @returns {string|null} null when the entry is not there
 */
export function removeEntry(text, launcher, addedNewline) {
  const command = escapeRegExp(toBytes(quoteValue(hookCommand(launcher))));
  const found = new RegExp(`(?<before>^|\\n)(?<header>${escapeRegExp(HEADER)}[ \\t]*\\r?\\n)`
    + `[ \\t]*command[ \\t]*=[ \\t]*${command}[ \\t]*\\r?\\n[ \\t]*event[ \\t]*=[ \\t]*pre-push[ \\t]*(?:\\r?\\n|$)`).exec(text);
  if (!found) return null;
  const before = text.slice(0, found.index + found.groups.before.length);
  const after = text.slice(found.index + found[0].length);
  if (continuesSection(after)) return `${before}${found.groups.header}${after}`;
  return addedNewline && after === '' ? before.replace(/\n$/, '') : `${before}${after}`;
}

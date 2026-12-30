// Finds an external program as an absolute path. Start only what this returns: given a bare name, Windows looks in the
// current folder first, so a repository could plant the program that works on it.
import { accessSync, constants, statSync } from 'node:fs';
import { delimiter, isAbsolute, join } from 'node:path';

export const isFile = (path) => statSync(path, { throwIfNoEntry: false })?.isFile() === true;

const runnable = (path, platform) => {
  if (!isFile(path)) return false;
  if (platform === 'win32') return true;
  try {
    accessSync(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
};

/** A PATH entry that means the same folder wherever it is read from. On Windows `\bin` depends on the current drive. */
const fixed = (folder) => isAbsolute(folder) && (process.platform !== 'win32' || /^(?:[A-Za-z]:|[\\/]{2})/.test(folder));

/**
 * The file names a program may have. Windows: the extensions PATHEXT lists, of those only what starts without a shell,
 * and `.cmd` and `.bat` as well where the caller says it can start them (`batch`).
 */
const fileNames = (name, { env, platform, batch }) => {
  if (platform !== 'win32') return [name];
  const startable = ['.com', '.exe', ...(batch ? ['.bat', '.cmd'] : [])];
  return (env.PATHEXT ?? env.PathExt ?? '.COM;.EXE;.BAT;.CMD')
    .toLowerCase()
    .split(';')
    .filter((extension) => startable.includes(extension))
    .map((extension) => `${name}${extension}`);
};

/**
 * The program `name` in the PATH folders, or null. Only the user sets PATH, so its absolute entries are trusted
 * wherever they lie. Empty and relative entries, `.` among them, are skipped, and the current folder is searched only
 * where PATH names it absolutely. `beside(folder)` may offer one more file to take from a folder.
 */
export const findProgram = (name, { env, platform = process.platform, batch = false, beside = () => null }) => {
  const folders = (env.PATH ?? env.Path ?? '')
    .split(delimiter)
    .map((folder) => folder.replace(/^"(.*)"$/, '$1'))
    .filter(fixed);
  for (const folder of folders) {
    const files = fileNames(name, { env, platform, batch }).map((file) => join(folder, file));
    const found = [...files, beside(folder)].find((path) => path !== null && runnable(path, platform));
    if (found) return found;
  }
  return null;
};

// Check which external filters Git status could run before querying the worktree.
import fs from 'node:fs';
import path from 'node:path';

const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });

function configuredFilters(git) {
  const settings = git(['config', '--null', '--get-regexp', '^filter[.].*[.](clean|process)$'], { raw: true });
  if (!settings.ok && settings.status === 1) return ok(new Set());
  if (!settings.ok) return err('cannot inspect configured Git clean filters');
  const effective = new Map(settings.value.split('\0').filter(Boolean).map((row) => {
    const separator = row.indexOf('\n');
    return separator < 0 ? [row, ''] : [row.slice(0, separator), row.slice(separator + 1)];
  }));
  const drivers = [...effective].filter(([, command]) => command !== '')
    .map(([key]) => key.slice('filter.'.length, key.lastIndexOf('.')));
  return ok(new Set(drivers));
}

function checkFilters(git, files, drivers) {
  if (!drivers.size || !files.length) return ok(null);
  const input = files.map((file) => file.name).join('\0') + '\0';
  const attrs = git(['check-attr', '-z', '--stdin', 'filter'], { raw: true, input });
  if (!attrs.ok) return err(`cannot inspect filter attributes on tracked paths: ${attrs.error}`);
  const fields = attrs.value.split('\0');
  if (fields.pop() !== '' || fields.length !== files.length * 3) {
    return err('cannot verify filter attributes on all tracked paths');
  }
  for (const [i, { name }] of files.entries()) {
    const [file, attribute, driver] = fields.slice(i * 3, i * 3 + 3);
    if (file !== name || attribute !== 'filter') return err('cannot verify filter attributes on all tracked paths');
    if (drivers.has(driver)) return err('cannot check status without running an external Git clean filter');
  }
  return ok(null);
}

function submoduleDirectory(folder, file) {
  const target = path.resolve(folder, file);
  if (path.relative(folder, target).split(path.sep).join('/') !== file) {
    return err('cannot verify a submodule worktree path for status');
  }
  const stat = fs.lstatSync(target, { throwIfNoEntry: false });
  if (!stat?.isDirectory()) return ok(null);
  const actual = fs.realpathSync(target);
  if (path.relative(folder, actual).split(path.sep).join('/') !== file) {
    return err('cannot verify a redirected submodule worktree for status');
  }
  const marker = fs.lstatSync(path.join(actual, '.git'), { throwIfNoEntry: false });
  return ok(marker ? actual : null);
}

function checkWorktree(readGitAt, folder) {
  const git = (args, options) => readGitAt(folder, args, options);
  const drivers = configuredFilters(git);
  if (!drivers.ok) return drivers;
  const index = git(['ls-files', '--stage', '-z'], { raw: true });
  if (!index.ok) return err(`cannot inspect tracked paths for status: ${index.error}`);
  const files = index.value.split('\0').filter(Boolean).map((row) => {
    const separator = row.indexOf('\t');
    return { name: row.slice(separator + 1), submodule: row.startsWith('160000 ') };
  });
  const filters = checkFilters(git, files, drivers.value);
  if (!filters.ok) return filters;
  const submodules = new Set(files.filter((file) => file.submodule).map((file) => file.name));
  for (const file of submodules) {
    const child = submoduleDirectory(folder, file);
    if (!child.ok) return child;
    if (child.value) {
      const result = checkWorktree(readGitAt, child.value);
      if (!result.ok) return result;
    }
  }
  return ok(null);
}

/** Verify that status can inspect the worktree and populated submodules without invoking configured clean filters. */
export function verifyStatusFilters(readGitAt, repo) {
  const root = readGitAt(repo, ['rev-parse', '--show-toplevel'], { raw: true });
  if (!root.ok) return err(`cannot locate the worktree for status: ${root.error}`);
  const lineEnding = process.platform === 'win32' ? /\r?\n$/ : /\n$/;
  const worktree = root.value.replace(lineEnding, '');
  if (!path.isAbsolute(worktree)) return err('cannot verify the absolute worktree path for status');
  try {
    const folder = fs.realpathSync(worktree);
    return checkWorktree(readGitAt, folder);
  } catch {
    return err('cannot inspect the worktree for external Git clean filters');
  }
}

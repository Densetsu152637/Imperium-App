// How a plan declares other plans and how a dependency names a node of one: `<name>:<node id>`. Pure.
export const NAME_RE = /^[a-z0-9][a-z0-9-]{0,39}$/;
const REPO_RE = /^(?!\.{1,2}\/)[A-Za-z0-9_.-]+\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/;
const BRANCH_RE = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}$/;

/** A folder inside a repository: forward slashes, relative, no `..`; `.` is the root. */
const isFolder = (p) => p === '.' || (/^[A-Za-z0-9._ /-]{1,200}$/.test(p) && !p.startsWith('-') && p.split('/').every((part) => !['', '.', '..'].includes(part)));

/** Messages for everything wrong with `externalPlans`. */
export function externalProblems(map) {
  if (map === null || typeof map !== 'object' || Array.isArray(map)) return ['externalPlans must be an object of name to { repo, path, branch }'];
  return Object.entries(map).flatMap(([name, d]) => {
    const at = `externalPlans.${name}`;
    if (!NAME_RE.test(name)) return [`${at}: a name is lower-case letters, digits and hyphens`];
    if (d === null || typeof d !== 'object' || Object.keys(d).sort().join() !== 'branch,path,repo') return [`${at} must be { repo, path, branch }`];
    return [
      ...(typeof d.repo === 'string' && REPO_RE.test(d.repo) ? [] : [`${at}: repo must be owner/name`]),
      ...(typeof d.path === 'string' && isFolder(d.path) ? [] : [`${at}: path must be a relative folder without ..`]),
      ...(typeof d.branch === 'string' && BRANCH_RE.test(d.branch) && !d.branch.includes('..') && !d.branch.endsWith('/') ? [] : [`${at}: branch must be a branch name`]),
    ];
  });
}

/** { name, id } when the part before the first colon is a declared name; otherwise null: the reference is local. */
export function splitRef(plan, ref) {
  const at = ref.indexOf(':');
  const name = ref.slice(0, at);
  return at > 0 && Object.hasOwn(plan.externalPlans ?? {}, name) ? { name, id: ref.slice(at + 1) } : null;
}

/** True when a dependency has the shape `<name>:<id>`, whether or not the name is declared. */
export const looksExternal = (ref, idRe) => /^[a-z0-9][a-z0-9-]*:/.test(ref) && idRe.test(ref.slice(ref.indexOf(':') + 1));

export const howToDeclare = (ref) => {
  const name = ref.slice(0, ref.indexOf(':'));
  return `${ref}: no other plan is declared as ${name}; declare it with: external add ${name} --repo <owner/name> --path <folder of the plan> [--branch main]`;
};

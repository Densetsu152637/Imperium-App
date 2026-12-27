// Repository names of a plan. plan.json may hold `repoAliases`, a map from every accepted spelling to the one name used
// for the repository (a name that maps to itself is that one name). Nothing is guessed: a name outside the map stays as
// written and is reported.
import { err, idCompare, ok, uniqSorted } from './result.mjs';
import { currentRepo } from './schema.mjs';

const aliasesOf = (plan) => plan.repoAliases ?? {};

/** The one name of a repository in this plan, or the name as written when the map does not know it. */
export function canonicalRepo(plan, name) {
  const map = aliasesOf(plan);
  const current = currentRepo(name);
  return Object.hasOwn(map, current) ? map[current] : current;
}

/** The canonical, de-duplicated repositories of a node. */
export const nodeRepos = (plan, node) => uniqSorted(node.repos.map((r) => canonicalRepo(plan, r)));

const GITHUB_RE = /^[A-Za-z0-9][A-Za-z0-9_-]{0,99}\/(?!\.{1,2}$)[A-Za-z0-9_.-]{1,100}$/;

/** The owner/name of a repository on GitHub: its one name, or the only other name of that form; null when there is none. */
export function githubRepo(plan, name) {
  const canonical = canonicalRepo(plan, name);
  if (GITHUB_RE.test(canonical)) return canonical;
  const spellings = Object.entries(aliasesOf(plan)).filter(([alias, target]) => target === canonical && GITHUB_RE.test(alias)).map(([alias]) => alias);
  return new Set(spellings.map((s) => s.toLowerCase())).size === 1 ? spellings[0] : null;
}

/** The key of a repository in facts and policy: its GitHub name in lower case, because GitHub ignores case. Null when unknown. */
export const repoKey = (plan, name) => githubRepo(plan, name)?.toLowerCase() ?? null;

/** The GitHub repositories of a node as keys; `unresolved` lists the names without an owner/name form. */
export function nodeRepoKeys(plan, node) {
  const names = uniqSorted(node.repos);
  return {
    keys: [...new Set(names.map((r) => repoKey(plan, r)).filter(Boolean))],
    unresolved: names.filter((r) => !repoKey(plan, r)),
  };
}

/** A pull request reference taken apart: { repo (key), number, key } with one spelling per pull request. */
export function parseRef(plan, ref) {
  const at = ref.lastIndexOf('#');
  const repo = repoKey(plan, ref.slice(0, at)) ?? ref.slice(0, at).toLowerCase();
  return { repo, number: Number(ref.slice(at + 1)), key: `${repo}#${ref.slice(at + 1)}` };
}

/** Names used by nodes that the alias map does not know. Empty while the plan has no map, because nothing is declared. */
export function unknownRepos(plan, nodes) {
  if (!plan.repoAliases) return [];
  return uniqSorted([...nodes].flatMap((n) => n.repos).filter((r) => !Object.hasOwn(plan.repoAliases, r)));
}

/** One sentence about unknown names, or null. */
export function unknownReposNote(plan, nodes) {
  const names = unknownRepos(plan, nodes);
  return names.length ? `${names.length} repository name(s) not in the alias map: ${names.join(', ')}` : null;
}

const withMap = (plan, entries) => {
  const { repoAliases: _old, ...rest } = plan;
  return entries.length ? { ...rest, repoAliases: Object.fromEntries(entries) } : rest;
};

/** Declare a repository and further names for it. Refuses a name that already means another repository. */
export function addRepoAliases(state, repository, names) {
  const map = aliasesOf(state.plan);
  const target = currentRepo(repository.trim());
  const all = uniqSorted([target, ...names.map((n) => currentRepo(n.trim()))]);
  if (all.includes('')) return err('a repository name cannot be empty');
  const taken = all.find((n) => Object.hasOwn(map, n) && map[n] !== target);
  if (taken) return err(`${taken} already stands for ${map[taken]}; run repo rm ${taken} first`);
  state.plan = withMap(state.plan, [...Object.entries(map), ...all.map((n) => [n, target])]);
  return ok({ text: `${target}: ${all.filter((n) => n !== target).join(', ') || 'no other names'}`, data: { repository: target, names: all } });
}

/** Remove names from the map. A repository's own name goes last, after its other names. */
export function removeRepoAliases(state, names) {
  const map = aliasesOf(state.plan);
  const gone = new Set(names.map((n) => currentRepo(n.trim())));
  const missing = [...gone].find((n) => !Object.hasOwn(map, n));
  if (missing !== undefined) return err(`${missing} is not in the alias map`);
  const left = Object.entries(map).filter(([n]) => !gone.has(n));
  const orphan = left.find(([, target]) => gone.has(target));
  if (orphan) return err(`${orphan[0]} still stands for ${orphan[1]}; remove it too`);
  state.plan = withMap(state.plan, left);
  return ok({ text: `removed ${[...gone].join(', ')}`, data: { removed: [...gone] } });
}

/** The repositories of a plan: name, other names and how many nodes use it, plus the names the map does not know. */
export function describeRepos({ plan, nodes }) {
  const all = [...nodes.values()];
  const unknown = unknownRepos(plan, all);
  const names = uniqSorted([...Object.values(aliasesOf(plan)), ...all.flatMap((n) => nodeRepos(plan, n))]);
  const repositories = names.map((name) => ({
    name,
    aliases: Object.entries(aliasesOf(plan)).filter(([alias, target]) => target === name && alias !== name).map(([alias]) => alias).sort(idCompare),
    nodes: all.filter((n) => nodeRepos(plan, n).includes(name)).length,
    known: !unknown.includes(name),
  }));
  return { repositories, unknown };
}

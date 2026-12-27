// Where `origin` really leads. Settings such as pushurl, insteadOf and pushInsteadOf can send a push to another repository
// than the one it is read from, so publish asks Git for the final addresses, checks every one, and uses only these.
import { git } from './git.mjs';
import { err, ok } from './result.mjs';

const ADDRESS_RE = /^(?:https:\/\/(?:[^@:/\s]+@)?github\.com\/|ssh:\/\/git@github\.com(?::22)?\/|git@github\.com:)([a-z0-9][a-z0-9-]*\/(?!\.{1,2}(?:\.git)?\/?$)[a-z0-9_.-]+?)(?:\.git)?\/?$/i;
/** The repository `owner/name` on github.com that an address names, in lower case, or null for every other address. */
export const repoOf = (address) => ADDRESS_RE.exec(address)?.[1].toLowerCase() ?? null;

const NOTHING = 'so nothing was published';

/** Would Git send this address on to yet another one? rules: [{ key, value }] of the sections url and remote. */
function isRewritten(address, rules, isPush) {
  return rules.some(({ key, value }) => {
    if (key.startsWith(`remote.${address}.`)) return true; // a remote with the address as its name
    const [, to, kind] = /^url\.(.*)\.(insteadof|pushinsteadof)$/s.exec(key) ?? [];
    return to !== undefined && (kind === 'insteadof' || isPush) && address.startsWith(value) && to !== value;
  });
}

/** { repo: 'owner/name', fetch, push }: one checked address for each direction, or an error. Only reads settings. */
export function resolveOrigin(folder) {
  const lists = [[], ['--push']].map((flag) => git(folder, 'remote', 'get-url', ...flag, '--all', 'origin'));
  const failed = lists.find((r) => !r.ok);
  if (failed) return err(`Git does not say where origin leads, ${NOTHING}: ${failed.error}`);
  const [fetch, push] = lists.map((r) => r.value.split(/\r?\n/).filter(Boolean));
  const repos = [...fetch, ...push].map(repoOf);
  if (repos.length === 0 || repos.includes(null)) return err(`origin leads to an address that is no repository on github.com, or that holds a password, ${NOTHING}. publish --no-push makes the commit only`);
  if (new Set(repos).size > 1) return err(`origin leads to more than one repository, ${NOTHING}; its addresses for reading and pushing must be the same repository`);
  const settings = git(folder, 'config', '--null', '--get-regexp', '^(url|remote)[.]');
  if (!settings.ok && settings.status !== 1) return err(`the Git settings cannot be read, ${NOTHING}: ${settings.error}`);
  const rules = (settings.value ?? '').split('\0').filter(Boolean).map((row) => ({ key: row.split('\n', 1)[0], value: row.slice(row.indexOf('\n') + 1) }));
  if (isRewritten(fetch[0], rules, false) || isRewritten(push[0], rules, true)) return err(`the Git settings send the address of origin on to another one (insteadOf or pushInsteadOf), ${NOTHING}; use one step from origin to github.com`);
  return ok({ repo: repos[0], fetch: fetch[0], push: push[0] });
}

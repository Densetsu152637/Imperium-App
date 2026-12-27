// Which commits and pull requests say that they revert earlier work. Only three wordings are read: `This reverts commit
// <sha>`, `Reverts owner/repo#N` and `Revert "... (#N)"`. A revert that says none of this cannot be found.
import { currentRepo } from './schema.mjs';
import { isTrusted } from './trust.mjs';

const COMMIT_RE = /\breverts\s+(?:merge\s+)?commit\s+([0-9a-f]{7,40})\b/gi;
const PULL_RE = /\breverts\s+(?:([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+))?#([1-9][0-9]*)\b/gi;
const TITLE_RE = /^\s*Revert\s+".*\(#([1-9][0-9]*)\)"/i;

/** What a text says it reverts, in the repository `repo` (repoKey), also under a name it had before: { shas, numbers, elsewhere },
 * or null. `elsewhere` lists [{ repo, number }] under other names, which the aliases of a plan may still explain. */
export function revertClaims(repo, title, body) {
  const text = `${title}\n${body}`;
  const shas = [...text.matchAll(COMMIT_RE)].map((m) => m[1].toLowerCase());
  const named = [...text.matchAll(PULL_RE)].map((m) => ({ repo: m[1] ? currentRepo(m[1]) : null, number: Number(m[2]) }));
  const isHere = (r) => r.repo === null || r.repo.toLowerCase() === repo;
  const numbers = named.filter(isHere).map((r) => r.number);
  const elsewhere = named.filter((r) => !isHere(r));
  const quoted = TITLE_RE.exec(title);
  if (quoted) numbers.push(Number(quoted[1]));
  return shas.length || named.length || quoted ? { shas: [...new Set(shas)], numbers: [...new Set(numbers)], elsewhere } : null;
}

/** A merged pull request counts whoever wrote it. An open one counts only from people who may push here. */
const counts = (pull) => pull.state === 'MERGED' || (pull.state === 'OPEN' && isTrusted(pull));

/**
 * Everything that says it reverts `pull`: [{ by, sha }]. `by` is the pull request reference, or the commit when it came
 * without one. A commit of the pull request itself never counts, so a change undone before the merge is no revert.
 * isSameRepo(name) says whether another name means this repository.
 */
export function revertsOf(repoFacts, pull, isSameRepo = () => false) {
  const own = [pull.mergeCommit, ...(pull.commits ?? [])].filter(Boolean);
  const hits = (claims) => claims !== null && (claims.numbers.includes(pull.number)
    || claims.elsewhere.some((r) => r.number === pull.number && isSameRepo(r.repo)) || claims.shas.some((s) => own.some((sha) => sha.startsWith(s))));
  const pulls = Object.values(repoFacts.pulls);
  const refOf = (p) => `${repoFacts.name}#${p.number}`;
  const found = new Map();
  const add = (by, sha) => { if (!found.has(by) || sha) found.set(by, { by, sha: sha ?? found.get(by)?.sha ?? null }); };
  for (const p of pulls) if (p.number !== pull.number && counts(p) && hits(p.reverts)) add(refOf(p), p.mergeCommit);
  for (const c of repoFacts.revertCommits) {
    if (own.includes(c.sha) || !hits(c.reverts)) continue;
    const carrier = pulls.find((p) => p.state === 'MERGED' && (p.mergeCommit === c.sha || p.commits?.includes(c.sha)));
    if (carrier?.number !== pull.number) add(carrier ? refOf(carrier) : c.sha, c.sha);
  }
  return [...found.values()];
}

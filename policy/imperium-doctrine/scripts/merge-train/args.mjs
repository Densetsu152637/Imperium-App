// Command-line parsing and help text of the merge train.

export const HELP = `usage: node merge-train.mjs --repo <owner/name> --base <branch> --checkout <path> --prs <n,n,...> [options]
       node merge-train.mjs --repo <owner/name> --base <branch> --checkout <path> <n> <n> ...

Merges the listed PRs, in order, through a train branch and prints a JSON summary on stdout (progress goes to
stderr). Exit status: 0 nothing failed, 1 a culprit, a stopped run or any error after preflight, 2 usage or
preflight error.

  --repo <owner/name>   repository on GitHub (required)
  --base <branch>       branch the PRs target and the train is cut from (required)
  --checkout <path>     clean worktree of that repository; the script switches branches in it (required)
  --prs <list>          comma-separated PR numbers, in merge order (or give them as positional arguments)
  --remote <name>       git remote of the repository (default origin)
  --timeout-min <n>     minutes to wait for the checks of one train head (default 90)
  --poll-sec <n>        first poll interval in seconds; it backs off by 1.5x up to 120 (default 20)
  --grace-sec <n>       how long to wait for the first check run to appear (default 180)
  --require <name>      a check run that must be present and successful on the train head; repeatable
                        (for example --require "CI gate")
  --any-check           merge without --require: one successful check is then enough (needed otherwise, unless
                        --dry-run)
  --allow-author <login>  author whose PRs may join the train; repeatable (default: the repository owner)
  --allow-forks         also admit PRs from forks and from authors not allowed above; the summary then flags
                        that the train contains outside code
  --dry-run             build the train locally to find conflicts; no push, no merge, no remote change
  --retire              after merging, retire every worktree of the repository whose head is a merged PR's head
                        (clean apart from build output; never the primary checkout; see retire.mjs)
  --help                this text

Provenance: by default only PRs from branches of the repository itself by an allowed author are admitted; others are
dropped as "refused: provenance". A train runs its PRs' code in CI, so use --allow-forks only on hosted runners.

Guards: the base branch is never pushed to or force-pushed; only refs/heads/train/* are pushed or deleted;
--admin is never used; a dirty checkout is refused; a squash merge is pinned to the head that was tested
(--match-head-commit), so a PR pushed to after the train was cut is not merged; a PR that is not open, is a
draft or targets another base is dropped before the train is built; nothing is merged if the base moved since the
train was cut. Repositories using the train must not require branches to be up to date before merging.`;


/** Parse the command line into options; throws an Error with a usage message for bad input. */
export function parseArgs(argv) {
  const o = { remote: 'origin', timeoutMin: 90, pollSec: 20, graceSec: 180, dryRun: false, prs: [], require: [], allowAuthors: [], allowForks: false, anyCheck: false, retire: false };
  const num = (flag, v) => {
    const n = Number(v);
    if (!Number.isFinite(n) || n <= 0) throw new Error(`${flag} needs a positive number`);
    return n;
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => {
      if (i + 1 >= argv.length) throw new Error(`${a} needs a value`);
      return argv[++i];
    };
    if (a === '--help' || a === '-h') o.help = true;
    else if (a === '--repo') o.repo = val();
    else if (a === '--base') o.base = val();
    else if (a === '--checkout') o.checkout = val();
    else if (a === '--remote') o.remote = val();
    else if (a === '--timeout-min') o.timeoutMin = num(a, val());
    else if (a === '--poll-sec') o.pollSec = num(a, val());
    else if (a === '--grace-sec') o.graceSec = num(a, val());
    else if (a === '--require') o.require.push(val());
    else if (a === '--allow-author') o.allowAuthors.push(val());
    else if (a === '--allow-forks') o.allowForks = true;
    else if (a === '--any-check') o.anyCheck = true;
    else if (a === '--dry-run') o.dryRun = true;
    else if (a === '--retire') o.retire = true;
    else if (a === '--prs') o.prs.push(...val().split(',').filter(Boolean));
    else if (/^\d+$/.test(a)) o.prs.push(a);
    else throw new Error(`unknown argument: ${a}`);
  }
  o.prs = o.prs.map((p) => {
    if (!/^\d+$/.test(p)) throw new Error(`not a PR number: ${p}`);
    return Number(p);
  });
  if (new Set(o.prs).size !== o.prs.length) throw new Error('duplicate PR number');
  if (o.help) return o;
  if (!o.repo || !/^[\w.-]+\/[\w.-]+$/.test(o.repo)) throw new Error('--repo <owner/name> is required');
  if (!o.base) throw new Error('--base is required');
  if (/^(train\/|-)/.test(o.base) || o.base.includes(':')) throw new Error('--base must be a real base branch (no leading -, no :, not train/)');
  if (/^-/.test(o.remote) || o.remote.includes(':')) throw new Error('--remote must be a remote name (no leading -, no :)');
  if (!o.checkout) throw new Error('--checkout is required');
  if (!o.prs.length) throw new Error('give at least one PR number');
  return o;
}

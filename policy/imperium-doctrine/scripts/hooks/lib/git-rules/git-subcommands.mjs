// Per-subcommand rules of the git guard. SUBCOMMANDS maps a git subcommand to its handler; the map is built once at
// module load, so the dispatch is a single lookup.
import { A, D, limitDeny, publishAsk } from './findings.mjs';
import {
  AM_SPEC, COMMIT_SPEC, MERGE_SPEC, PULL_SPEC, PUSH_SPEC, REBASE_SPEC, RESET_SPEC, hasLong, scanOptions,
} from './specs.mjs';
import { headIsAncestorOf, headIsPushed, parseGitGlobals, protectedBranchNames, refIsTag } from './git-state.mjs';

/**
 * What a handler receives: `rest` (arguments after the subcommand), `sub`, and the repository queries bound to this
 * command (`pushed()`, `ffTo(target)`, `isTag(name)`), plus `ctx` (isLeaf, cwd and the injected overrides).
 * @typedef {{ rest: string[], sub: string, ctx: object, globals: object, pushed: () => boolean, ffTo: (target: string) => boolean, isTag: (name: string) => boolean }} GitCall
 */

const rewriteDeny = (what) => D('rewrite-pushed', `${what} would rewrite history that is already on a remote branch (git branch -r --contains HEAD is non-empty). Add a new commit instead, or ask the user.`);

/** Whether a push refspec (or `tag <name>` argument) names a tag: refs/tags/*, a version-like name or a local tag. */
function isTagSource(p, isTag) {
  const src = p.replace(/^\+/, '').split(':')[0];
  if (/(^|:)refs\/tags\//.test(p.replace(/^\+/, ''))) return true;
  if (!src || src === 'HEAD' || src.startsWith('refs/')) return false;
  return /^v?\d+(\.\d+)+([-+][0-9A-Za-z.-]+)?$/.test(src) || isTag(src);
}

const LEAF_PUSH_FIXED = new Set(['main', 'master', 'experimental']);
const LEAF_PUSH_SHORTS = new Set(['u', 'n', 'q', 'v']);
const LEAF_PUSH_LONGS = new Set(['set-upstream', 'dry-run', 'quiet', 'verbose', 'porcelain', 'progress']);
const leafPushDeny = (why) => D('leaf-push', `A subagent may only push its own feature branch with an explicit destination, for example git push -u origin HEAD:refs/heads/<branch>. ${why} Report the commit SHA to root instead.`);

/**
 * Run-time expansion the guard cannot resolve in a word: `$` (variables and substitutions, which bash may also split
 * into several words), bash globs and brace lists, a backtick, a PowerShell array comma or a leading splat `@`.
 */
const UNCERTAIN = /[$*?[\]{},`]|^@/;
const isUncertain = (w) => UNCERTAIN.test(String(w));
const unreadableDeny = (what) => leafPushDeny(`${what} holds an expansion, glob, brace list or splat the guard cannot read, so it fails closed. Write the words out literally.`);

/** Bash drops a backslash before an ordinary character (`pu\sh` is push, `\-c` is -c); the parser keeps it (Windows paths). */
const unescape = (w) => String(w).replace(/\\/g, '');
const isOptionWord = (w) => unescape(w).startsWith('-');
/** An option word with its name unescaped and any value after `=` kept as typed (`--repo=C:\x`); other words unchanged. */
function normOption(w) {
  if (!isOptionWord(w)) return w;
  const eq = w.indexOf('=');
  return eq < 0 ? unescape(w) : unescape(w.slice(0, eq)) + w.slice(eq);
}
/** A subcommand argument as bash reads it, for matching: option names and plain words unescaped, option values kept. */
const normArg = (w) => (isOptionWord(w) ? normOption(w) : unescape(w));

/**
 * Whether a subagent's push is allowed: exactly `<remote> <refspec>` with plain options, one explicit destination
 * branch that is not main, master, experimental, the default or the integration branch, and nothing that forces,
 * deletes, mirrors or publishes tags. Returns null when allowed, else the reason. Anything not understood is refused.
 */
function leafPushRefusal(o, globals, ctx, isTag, raw) {
  if (raw.some((a) => !isOptionWord(a) && a.includes('\\'))) return 'A backslash in the remote or refspec is not allowed.';
  const badLong = o.longs.find((l) => !LEAF_PUSH_LONGS.has(l));
  if (badLong) return `The option --${badLong} is not allowed.`;
  const badShort = [...o.shorts].find((c) => !LEAF_PUSH_SHORTS.has(c));
  if (badShort) return `The option -${badShort} is not allowed.`;
  if (o.positionals.length !== 2) return 'Name the remote and one refspec.';
  const [remote, spec] = o.positionals;
  const remotes = new Set(['origin', ...String(process.env.DOCTRINE_PUSH_REMOTES ?? '').split(',').map((s) => s.trim()).filter(Boolean)]);
  if (!remotes.has(remote)) return 'The remote must be origin (or listed in DOCTRINE_PUSH_REMOTES).';
  if (globals.configKeys.length) return 'git -c and --config-env are not allowed on a push.';
  if (spec.startsWith('+') || spec.startsWith(':')) return 'Force and deletion refspecs are not allowed.';
  if (isTagSource(spec, isTag)) return 'Tag pushes are not allowed.';
  const parts = spec.split(':');
  if (parts.length > 2) return 'The refspec is not understood.';
  const dst = parts.length === 2 ? parts[1] : parts[0];
  if (!dst || dst === 'HEAD') return 'Give the destination branch explicitly (HEAD:refs/heads/<branch>), not HEAD alone.';
  if (parts.length === 2 && !/^(HEAD|[A-Za-z0-9_][A-Za-z0-9._\/-]*)$/.test(parts[0])) return 'The refspec source is not a plain ref.';
  const branch = dst.startsWith('refs/heads/') ? dst.slice('refs/heads/'.length) : dst;
  // Allowlist: every segment starts with a letter or digit, so //, /., a leading . or -, and a trailing / fail; a first
  // segment git would read as a ref namespace (heads/main resolves to refs/heads/main) is refused.
  const segments = branch.split('/');
  const plain = segments.every((s) => /^[A-Za-z0-9_][A-Za-z0-9._-]*$/.test(s) && !s.endsWith('.lock') && !s.endsWith('.') && !s.includes('..'));
  if (!plain || /^(refs|heads|tags|remotes|notes)$/i.test(segments[0])) return 'The destination must be a plain branch name.';
  const lower = branch.toLowerCase();
  if (LEAF_PUSH_FIXED.has(lower)) return `Pushing to ${branch} is not allowed.`;
  const guarded = ctx.protectedBranches ?? protectedBranchNames(globals, ctx.cwd, remote, ctx.queryBudget);
  if (guarded.has(lower)) return `${branch} is the default or integration branch.`;
  return null;
}

/** git push: force, mirror, --no-verify, leaf pushes, remote deletes and tag publication. */
function push({ rest, raw, ctx, isTag, globals }) {
  const out = [];
  const o = scanOptions(rest, PUSH_SPEC);
  const force = o.rawLongs.some((k) => k.length >= 2 && ('force'.startsWith(k) || k.startsWith('force'))) || o.shorts.has('f') || o.positionals.some((p) => p.startsWith('+'));
  if (force) out.push(D('force-push', 'Force pushes (-f, --force, --force-with-lease, --force-if-includes, +refspec) are blocked. Use a normal push, or ask the user.'));
  if (hasLong(o, 'mirror')) out.push(D('mirror-push', 'git push --mirror can delete or overwrite remote refs and is blocked.'));
  if (hasLong(o, 'no-verify')) out.push(D('no-verify', '--no-verify skips the repository hooks and is blocked. Fix the hook failure instead.'));
  if (ctx.isLeaf) {
    const why = leafPushRefusal(o, globals, ctx, isTag, raw);
    if (why) out.push(leafPushDeny(why));
  }
  const del = hasLong(o, 'delete') || o.shorts.has('d') || o.positionals.some((p) => p.length > 1 && p.startsWith(':'));
  if (del) out.push(A('delete-ref', 'This push deletes a remote branch or tag. Only root deletes remote refs; report the ref instead.'));
  // Tag pushes: --tags, --follow-tags, `tag <name>`, or a refspec source after the remote that is refs/tags/*,
  // version-like (v1.2.3) or a local tag.
  const tags = hasLong(o, 'tags') || hasLong(o, 'follow-tags') || o.positionals.includes('tag') || o.positionals.slice(1).some((p) => isTagSource(p, isTag));
  if (tags && !hasLong(o, 'dry-run') && !o.shorts.has('n')) out.push(publishAsk('This tag push'));
  return out;
}

const REMOTE_READ = new Set(['show', 'get-url']);
/** git remote for a subagent: only listing and reading; add, set-url, rename and remove could retarget a push. */
function remote({ rest, ctx }) {
  if (!ctx.isLeaf) return [];
  const words = rest.filter((a) => !a.startsWith('-'));
  return words.length && !REMOTE_READ.has(words[0]) ? [leafPushDeny('git remote may only list or read for a subagent.')] : [];
}

/**
 * Config keys a subagent may not set, with git config or with git -c / --config-env: they retarget a push (remote.*,
 * url.*), define a command (alias.*), pull in other config (include.*, includeIf.*), or name a program git runs
 * (credential helpers, core.sshCommand and the other command keys, tool commands, hooks, submodule `!cmd` updates,
 * maintenance repositories, template directories), or reroute the connection (http proxies, ssh.variant).
 */
const LEAF_CONFIG_DENY = /^(remote|url|alias|include|credential|protocol|pager\.|gpg\.|filter\.|uploadpack\.|ssh\.|http\..*proxy|mergetool\.|difftool\.|hook\.|maintenance\.|init\.|core\.(sshcommand|hookspath|fsmonitor|gitproxy|askpass|editor|pager|alternaterefscommand)|interactive\.difffilter|sequence\.editor|diff\.external|diff\..+\.(command|textconv)$|merge\..+\.driver$|submodule\..+\.update$|man\.|browser\.|web\.browser|help\.(browser|format))/i;

/** Long option `key` (as typed, before `=`) is `full` or a prefix of it at least `min` characters long (git abbreviations). */
const longIs = (key, full, min = 3) => key === full || (key.length >= min && full.startsWith(key));
/** The long option names (before `=`) among `rest`. */
const longKeys = (rest) => rest.filter((a) => a.startsWith('--') && a.length > 2).map((a) => a.slice(2).split('=')[0]);
/** Whether a short-option word (`-x`, `-ix`) holds `ch` (a stuck value may hold it too; that over-denies, never under). */
const shortHas = (rest, ch) => rest.some((a) => /^-[^-]/.test(a) && a.includes(ch));

/**
 * Subagent findings for allowlisted subcommands whose options or verbs run a command string or name a program:
 * rebase --exec / -x, help -m / -w / -i (a viewer command from config), submodule foreach, bisect run,
 * grep -O / --open-files-in-pager, --upload-pack / --receive-pack /
 * --exec on fetch-like commands, and clone or init options that pick hooks or config (--template, clone -c / -u).
 * They are denied rather than parsed: the guard does not analyse the strings they carry.
 */
function leafExecFindings(sub, rest) {
  const keys = longKeys(rest);
  const deny = (what) => [leafPushDeny(`${what} runs a command the guard does not analyse and is not allowed for a subagent.`)];
  if (sub === 'rebase' && (keys.some((k) => longIs(k, 'exec', 2)) || shortHas(rest, 'x'))) return deny('git rebase --exec / -x');
  if (sub === 'help' && (shortHas(rest, 'm') || shortHas(rest, 'w') || shortHas(rest, 'i') || keys.some((k) => ['man', 'web', 'info'].some((f) => longIs(k, f, 2))))) return deny('git help -m / -w / -i (a viewer command from config)');
  if (sub === 'submodule' && rest.includes('foreach')) return deny('git submodule foreach');
  if (sub === 'bisect' && rest.includes('run')) return deny('git bisect run');
  if (sub === 'grep' && (keys.some((k) => longIs(k, 'open-files-in-pager', 2)) || shortHas(rest, 'O'))) return deny('git grep -O / --open-files-in-pager');
  if (['fetch', 'pull', 'clone', 'ls-remote', 'archive', 'fetch-pack', 'submodule'].includes(sub)
    && keys.some((k) => ['upload-pack', 'receive-pack', 'exec'].some((f) => longIs(k, f, 2)))) return deny(`git ${sub} --upload-pack / --receive-pack / --exec`);
  if ((sub === 'clone' || sub === 'init' || sub === 'init-db') && keys.some((k) => longIs(k, 'template'))) return deny(`git ${sub} --template (hooks from a template directory)`);
  if (sub === 'clone' && (keys.some((k) => longIs(k, 'config')) || shortHas(rest, 'c') || shortHas(rest, 'u'))) return deny('git clone -c / --config / -u');
  return [];
}

/** The git arguments `git for-each-repo` runs in each repository: the words after its own options (--config, --keep-going, --). */
function forEachRepoArgs(rest) {
  let k = 0;
  while (k < rest.length && rest[k].startsWith('-')) {
    if (rest[k] === '--') { k++; break; }
    k += rest[k] === '--config' ? 2 : 1;
  }
  return rest.slice(k);
}

/**
 * The subcommands a subagent may run: git's builtin commands (as of git 2.39, without the internal `--` helpers) and
 * the core scripts every git ships (bisect, submodule, request-pull). Left out as well: builtins that run commands or
 * git itself from their arguments or config, or read credentials (for-each-repo, filter-branch, difftool, mergetool,
 * maintenance, hook, remote-ext, remote-fd, credential*, and the server sides receive-pack, upload-pack,
 * upload-archive). git never lets an alias shadow one of these, so an alias from -c, the environment or a config file
 * the subagent wrote cannot run under a name on this list. Names newer gits added are left out (on an older git they
 * could be aliases), and so are add-ons that may be missing (subtree, lfs). Matched exactly: git's command lookup is
 * case-sensitive, alias lookup is not.
 */
const LEAF_SUBCOMMANDS = new Set(`add am annotate apply archive bisect blame branch bugreport bundle cat-file check-attr
  check-ignore check-mailmap check-ref-format checkout checkout-index cherry cherry-pick clean clone column commit commit-graph
  commit-tree config count-objects describe diagnose diff diff-files diff-index diff-tree fast-export fast-import
  fetch fetch-pack fmt-merge-msg for-each-ref format-patch fsck fsck-objects gc get-tar-commit-id grep hash-object
  help index-pack init init-db interpret-trailers log ls-files ls-remote ls-tree mailinfo mailsplit merge
  merge-base merge-file merge-index merge-ours merge-recursive merge-recursive-ours merge-recursive-theirs
  merge-subtree merge-tree mktag mktree multi-pack-index mv name-rev notes pack-objects pack-redundant pack-refs
  patch-id pickaxe prune prune-packed pull push range-diff read-tree rebase reflog remote repack replace
  request-pull rerere reset restore rev-list rev-parse revert rm send-pack shortlog show show-branch show-index
  show-ref sparse-checkout stage stash status stripspace submodule switch symbolic-ref tag unpack-file
  unpack-objects update-index update-ref update-server-info var verify-commit verify-pack verify-tag version
  whatchanged worktree write-tree`.split(/\s+/));

/** git config for a subagent: reads pass; a write of a denied key, or with a word the guard cannot read, is denied. */
function config({ rest, ctx }) {
  if (!ctx.isLeaf) return [];
  if (rest.some((a) => /^--(get|get-all|get-regexp|list|get-urlmatch)$/.test(a) || a === '-l')) return [];
  if (rest.some((a) => LEAF_CONFIG_DENY.test(a))) return [leafPushDeny('git config may not write remote, url, alias, include, credential or command keys (such as core.sshCommand) for a subagent.')];
  return rest.some(isUncertain) ? [unreadableDeny('A git config write')] : [];
}

/**
 * git send-pack / git http-push: low-level pushes. For a leaf each is a push; --force / +refspec is a force push and
 * --mirror a mirror push.
 */
const lowLevelPush = (name) => ({ rest, ctx }) => {
  const out = [];
  if (rest.some((a) => a === '--force' || a === '-f' || /^\+./.test(a))) out.push(D('force-push', `Force pushes (${name} --force, +refspec) are blocked. Use a normal push, or ask the user.`));
  if (rest.includes('--mirror')) out.push(D('mirror-push', `Mirror pushes (${name} --mirror) overwrite every remote ref and are blocked. Push named branches, or ask the user.`));
  if (ctx.isLeaf) out.push(leafPushDeny(`${name} is a low-level push and is not allowed.`));
  return out;
};

/**
 * git subtree push: a push of a subtree split; for a leaf it is a push. git-subtree parses options anywhere and accepts
 * abbreviations, so any word `push` is denied, and so is any word the guard cannot read (it could expand to push).
 */
function subtree({ rest, ctx }) {
  if (!ctx.isLeaf) return [];
  if (rest.includes('push')) return [leafPushDeny('git subtree push is not allowed.')];
  return rest.some(isUncertain) ? [unreadableDeny('A git subtree command')] : [];
}

/** git commit: --no-verify / -n, and --amend of a commit already on a remote branch. */
function commit({ rest, pushed }) {
  const out = [];
  const o = scanOptions(rest, COMMIT_SPEC);
  if (hasLong(o, 'no-verify') || o.shorts.has('n')) out.push(D('no-verify', 'commit --no-verify / -n skips the repository hooks and is blocked. Fix the hook failure instead.'));
  if (hasLong(o, 'amend') && pushed()) out.push(rewriteDeny('commit --amend'));
  return out;
}

/** git merge: --no-verify. */
function merge({ rest }) {
  const o = scanOptions(rest, MERGE_SPEC);
  return hasLong(o, 'no-verify') ? [D('no-verify', 'merge --no-verify skips the repository hooks and is blocked.')] : [];
}

/** git pull and git am: --no-verify (for pull, -n is --no-stat, so only the long form skips hooks). */
function pullOrAm({ rest, sub }) {
  const o = scanOptions(rest, sub === 'pull' ? PULL_SPEC : AM_SPEC);
  return hasLong(o, 'no-verify') ? [D('no-verify', `${sub} --no-verify skips the repository hooks and is blocked.`)] : [];
}

const REBASE_RESUME = ['continue', 'abort', 'skip', 'quit', 'edit-todo', 'show-current-patch'];
const REBASE_PLAIN_LONGS = ['autostash', 'no-autostash', 'quiet', 'verbose', 'no-stat', 'stat', 'no-verify'];

/** git rebase: --no-verify, and a rebase of pushed history that is not a fast-forward or a resume. */
function rebase({ rest, pushed, ffTo }) {
  const out = [];
  const o = scanOptions(rest, REBASE_SPEC);
  if (hasLong(o, 'no-verify')) out.push(D('no-verify', 'rebase --no-verify skips the repository hooks and is blocked.'));
  const resume = REBASE_RESUME.some((f) => o.longs.includes(f));
  // `git rebase <upstream>` where HEAD is an ancestor of upstream only fast-forwards.
  const plain = o.longs.every((l) => REBASE_PLAIN_LONGS.includes(l)) && [...o.shorts].every((c) => 'qv'.includes(c));
  // With no positional the upstream is the branch's configured upstream (@{u}).
  const target = o.positionals.length === 0 ? '@{u}' : o.positionals.length === 1 && !o.positionals[0].startsWith('-') ? o.positionals[0] : null;
  const ff = plain && target !== null && ffTo(target);
  if (!resume && pushed() && !ff) out.push(rewriteDeny('rebase'));
  return out;
}

/** git reset to another commit while HEAD is on a remote branch, unless it only fast-forwards. */
function reset({ rest, pushed, ffTo }) {
  const o = scanOptions(rest, RESET_SPEC);
  const mode = ['hard', 'soft', 'mixed', 'merge', 'keep'].some((m) => o.longs.includes(m));
  const refs = o.positionals.filter((p) => p !== 'HEAD' && p !== '@');
  const candidate = mode ? refs.length > 0 : refs.some((r) => /[~^]|@\{/.test(r));
  const ff = mode && refs.length === 1 && ffTo(refs[0]);
  return candidate && pushed() && !ff ? [rewriteDeny('reset to another commit')] : [];
}

/** git filter-branch and git filter-repo (except `filter-repo --analyze`) while HEAD is on a remote branch. */
function filterHistory({ rest, sub, pushed }) {
  const readOnly = sub === 'filter-repo' && rest.includes('--analyze');
  return !readOnly && pushed() ? [rewriteDeny(sub)] : [];
}

/** Subcommand name to handler: (call) => findings. */
const SUBCOMMANDS = new Map([
  ['push', push],
  ['remote', remote],
  ['config', config],
  ['commit', commit],
  ['merge', merge],
  ['pull', pullOrAm],
  ['am', pullOrAm],
  ['rebase', rebase],
  ['reset', reset],
  ['filter-branch', filterHistory],
  ['filter-repo', filterHistory],
  ['send-pack', lowLevelPush('git send-pack')],
  ['http-push', lowLevelPush('git http-push')],
  ['subtree', subtree],
]);

/**
 * Findings for one git invocation (`git <args>`): global-option checks, the subcommand's rules and the root intake gate.
 * @param {string[]} args words after `git`
 * @param {{ isLeaf?: boolean, cwd?: string, intakeMessage?: string, headIsPushed?: Function, headIsAncestorOf?: Function, refIsTag?: Function, queryBudget?: () => number }} ctx
 *   the evaluation context; the repository queries may be overridden for tests, and `queryBudget` gives the
 *   milliseconds the next query may take
 * @returns {{ level: 'deny' | 'ask', rule: string, message: string }[]}
 */
export function analyzeGit(args, ctx) {
  // Global option names are unescaped before parsing (`-\c`, `\-c` are -c in bash); their values (`-C C:\dir`) are not.
  const parsed = parseGitGlobals(args.map(normOption));
  const { globals } = parsed;
  const keys = globals.configKeys.map((k) => unescape(k).toLowerCase());
  const sub = parsed.sub && unescape(parsed.sub);
  const rest = parsed.rest.map(normArg);
  const out = [];
  // help.autocorrect runs a guessed subcommand in place of an unknown one, past every rule here (everyone).
  if (keys.includes('help.autocorrect')) out.push(limitDeny('git -c help.autocorrect would run a subcommand git guesses, which the guard cannot check (autocorrect). Type the subcommand exactly'));
  if (keys.includes('core.hookspath')) {
    out.push(D('hooks-path', 'Overriding core.hooksPath bypasses repository hooks. Run git without -c core.hooksPath.'));
  }
  if (ctx.isLeaf) out.push(...leafGlobalFindings(args, parsed, keys));
  // An alias defined on the command line and invoked (`git -c alias.f="push --force" f`) hides the real subcommand.
  if (sub && keys.includes(`alias.${sub.toLowerCase()}`)) out.push(limitDeny(`git -c alias.${sub} defines the subcommand it runs, so its rules cannot be checked (inline alias). Run the command directly`));
  if (!sub) return out;
  // ctx.probe: the words after an unknown command name, tested as if they were git arguments (not known to be git).
  if (ctx.isLeaf && !ctx.probe && !isUncertain(sub) && !LEAF_SUBCOMMANDS.has(sub)) {
    out.push(leafPushDeny(`git ${sub} is not a builtin git command; a subagent runs only those (an unknown name may be an alias defined in config or the environment).`));
  }
  // A subcommand built at run time (`git $S`, `git {push,}`, `git pus?`) is not known.
  if (isUncertain(sub) && !ctx.isLeaf && rest.some((a) => /^(--no-verify|--mirror|-f|--force.*|\+.*)$/.test(a))) out.push(limitDeny('the git subcommand is built at run time and its arguments include a force, mirror or --no-verify (dynamic subcommand)'));
  const call = {
    rest,
    raw: parsed.rest,
    sub,
    ctx,
    globals,
    pushed: () => (ctx.headIsPushed ?? headIsPushed)(globals, ctx.cwd, ctx.queryBudget),
    ffTo: (target) => (ctx.headIsAncestorOf ?? headIsAncestorOf)(globals, ctx.cwd, target, ctx.queryBudget),
    isTag: (name) => (ctx.refIsTag ?? refIsTag)(globals, ctx.cwd, name, ctx.queryBudget),
  };
  out.push(...(SUBCOMMANDS.get(sub)?.(call) ?? []));
  if (ctx.isLeaf && !ctx.probe) out.push(...leafExecFindings(sub, rest));
  // git for-each-repo runs `git -C <repo> <args>` for each configured repository: its args are a git command too.
  if (sub === 'for-each-repo') out.push(...analyzeGit(forEachRepoArgs(rest), ctx));
  // Root intake gate: ctx.intakeMessage is set only for root without the intake marker.
  if (ctx.intakeMessage && (sub === 'commit' || sub === 'push')) out.push(D('intake', ctx.intakeMessage));
  return out;
}

/**
 * Leaf findings on the words before and at the subcommand: a config key a leaf may not set with -c / --config-env
 * (an alias, a remote or url, a command key), or a word the guard cannot read (`git -C $D`, `git -$O`, `git $S`):
 * bash may expand or split it into other options or into push.
 */
function leafGlobalFindings(args, parsed, keys) {
  const out = [];
  if (args.slice(0, args.length - parsed.rest.length).some((a) => normOption(a).startsWith('--exec-path='))) {
    out.push(leafPushDeny('git --exec-path= is not allowed for a subagent (like GIT_EXEC_PATH, it chooses which git programs run).'));
  }
  const bad = keys.find((k) => LEAF_CONFIG_DENY.test(k));
  if (bad) out.push(leafPushDeny(`git -c / --config-env ${bad} is not allowed for a subagent (it can define an alias, retarget a remote or run a program).`));
  const head = args.slice(0, args.length - parsed.rest.length);
  if (head.some(isUncertain)) out.push(unreadableDeny('The git subcommand or a global option'));
  return out;
}

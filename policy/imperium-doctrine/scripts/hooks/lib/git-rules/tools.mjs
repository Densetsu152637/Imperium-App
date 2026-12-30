// Commands other than git (hooks/README.md rules `publish`, `infra-apply`, `leaf-pr` and `leaf-queue`). TOOLS maps
// a command name to its handler, built once at module load.
import { onlyLists } from '../../../ledger/queue/argv.mjs';
import { D, infraAsk, publishAsk } from './findings.mjs';

/** First positional word (lower-cased) and the words after it; options in valueFlags take the next word. */
function verbOf(args, valueFlags = new Set()) {
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--') return { verb: String(args[i + 1] ?? '').toLowerCase() || null, rest: args.slice(i + 2) };
    if (a.startsWith('-') || a.startsWith('+')) {
      if (valueFlags.has(a)) i++;
      continue;
    }
    return { verb: a.toLowerCase(), rest: args.slice(i + 1) };
  }
  return { verb: null, rest: [] };
}

// A dry run publishes or applies nothing. --dry-run=none, =false and =0 are real runs.
const isDryRun = (args) => args.some((a) => /^--dry-run(=(?!(none|false|0)$).+)?$/i.test(a));

const NPM_VALUE = new Set(['-w', '--workspace', '--prefix', '-C', '--dir', '--filter', '--registry', '--userconfig', '--cwd']);
const CARGO_VALUE = new Set(['-Z', '-C', '--config', '--manifest-path', '-p', '--package']);
const PULUMI_VALUE = new Set(['-C', '--cwd', '-s', '--stack']);
const KUBECTL_VALUE = new Set(['-n', '--namespace', '--context', '--kubeconfig', '--cluster', '--user', '-s', '--server', '--token', '--as']);
const GH_VALUE = new Set(['-R', '--repo']);
const HELM_VALUE = new Set(['-n', '--namespace', '--kube-context', '--kubeconfig']);

/** npm, pnpm and yarn: `publish` (also `yarn npm publish`) unless a dry run. */
function jsPackage(head, args) {
  let { verb, rest } = verbOf(args, NPM_VALUE);
  if (head === 'yarn' && verb === 'npm') ({ verb, rest } = verbOf(rest, NPM_VALUE));
  return verb === 'publish' && !isDryRun(rest) ? [publishAsk(`${head} publish`)] : [];
}

/** cargo publish unless a dry run. */
function cargo(head, args) {
  const { verb, rest } = verbOf(args, CARGO_VALUE);
  return verb === 'publish' && !isDryRun(rest) && !rest.includes('-n') ? [publishAsk('cargo publish')] : [];
}

/** twine upload. */
function twine(head, args) {
  return verbOf(args).verb === 'upload' ? [publishAsk('twine upload')] : [];
}

/** Whether a gh command line asks for a draft: --draft, -d or --draft=true, and not --draft=false. */
const PR_BOOL = new Set(['--fill', '--fill-first', '--fill-verbose', '--no-maintainer-edit', '--dry-run']);
const PR_VALUE = new Set(['-t', '--title', '-b', '--body', '-F', '--body-file', '-B', '--base', '-H', '--head', '-a', '--assignee', '-l', '--label', '-m', '--milestone', '-p', '--project', '-r', '--reviewer', '-T', '--template', '--recover']);
/**
 * Whether `gh pr create` arguments are an allowlisted draft: exactly one --draft or -d, only known flags (value flags
 * consume the next word), no short clusters, --web, --repo or positionals. Anything unparsed is refused.
 */
function isDraftCreate(args) {
  let drafts = 0;
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '-d' || /^--draft(=true)?$/i.test(a)) drafts++;
    else if (PR_BOOL.has(a)) continue;
    else if (PR_VALUE.has(a)) i++;
    else if (/^--(title|body|body-file|base|head|assignee|label|milestone|project|reviewer|template|recover)=/.test(a)) continue;
    else return false;
  }
  return drafts === 1;
}

/** gh pr for a subagent: merge and ready are root's; create only as a draft. */
function leafPr(verb, rest) {
  if (verb === 'merge') return [D('leaf-pr', 'A subagent never merges a pull request. Report it to root, which merges under the default merge rule.')];
  if (verb === 'ready') return [D('leaf-pr', 'A subagent never marks a pull request ready. Root does that after the critic gate; leave the PR a draft.')];
  if (verb === 'create' && !isDraftCreate(rest)) return [D('leaf-pr', 'A subagent opens its pull request as a draft only: use gh pr create --draft --base <base> --title "<title>" --body-file <file>.')];
  return [];
}

const API_BOOL = new Set(['--paginate', '--slurp', '-i', '--include', '--silent', '--verbose']);
const API_VALUE = new Set(['-H', '--header', '-q', '--jq', '-t', '--template', '--cache']);
/**
 * Whether gh api arguments are not a plain read: allowlist of one endpoint (not graphql), GET only (any -X or --method
 * value other than GET, attached or not, is a write), no fields or input, and only read-shaping flags. Unparsed is a write.
 */
function leafApiWrites(args) {
  let endpoints = 0;
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    let method = null;
    if (/^-X./.test(a)) method = a.slice(2);
    else if (a === '-X' || a === '--method') method = args[++i] ?? '';
    else if (a.startsWith('--method=')) method = a.slice(9);
    if (method !== null) { if (!/^GET$/i.test(method)) return true; continue; }
    if (API_BOOL.has(a)) continue;
    if (API_VALUE.has(a) || /^-[Hqt]./.test(a) || /^--(header|jq|template|cache)=/.test(a)) {
      const v = API_VALUE.has(a) ? args[++i] ?? '' : a;
      if (/override/i.test(v)) return true;
      continue;
    }
    if (a.startsWith('-')) return true;
    endpoints++;
    if (/graphql/i.test(a)) return true;
  }
  return endpoints !== 1;
}

/** gh release create, gh release edit that clears --draft, and (subagents) gh pr merge, ready and non-draft create. */
function gh(head, args, ctx = {}) {
  const { verb, rest } = verbOf(args, GH_VALUE);
  if (ctx.isLeaf && verb === 'alias') return [D('leaf-pr', 'A subagent may not define gh aliases; they can hide a merge.')];
  if (ctx.isLeaf && verb === 'api' && leafApiWrites(rest)) return [D('leaf-pr', 'A subagent may only read through gh api (no method, field, input or graphql); a merge can go through it.')];
  if (ctx.isLeaf && verb === 'pr') {
    if (args.some((a) => /^-R/.test(a) || /^--repo(=|$)/.test(a) || a === '-w' || a === '--web')) return [D('leaf-pr', 'A subagent runs gh pr against the current repository only (no --repo or --web).')];
    const pr = verbOf(rest, GH_VALUE);
    const found = leafPr(pr.verb, pr.rest);
    if (found.length) return found;
  }
  const sub = verb === 'release' ? verbOf(rest, GH_VALUE) : { verb: null, rest: [] };
  if (sub.verb === 'create') return [publishAsk('gh release create')];
  const undraft = sub.rest.some((a, i) => /^--draft=(false|0)$/i.test(a) || (a === '--draft' && /^(false|0)$/i.test(sub.rest[i + 1] ?? '')));
  return sub.verb === 'edit' && undraft ? [publishAsk('gh release edit --draft=false')] : [];
}

/** terraform and tofu apply or destroy. */
function terraform(head, args) {
  const { verb } = verbOf(args);
  return verb === 'apply' || verb === 'destroy' ? [infraAsk(`${head} ${verb}`)] : [];
}

/** pulumi up, update or destroy. */
function pulumi(head, args) {
  const { verb } = verbOf(args, PULUMI_VALUE);
  return verb === 'up' || verb === 'update' || verb === 'destroy' ? [infraAsk(`pulumi ${verb}`)] : [];
}

/** kubectl verbs that change a cluster, unless a dry run. */
function kubectl(head, args) {
  const { verb, rest } = verbOf(args, KUBECTL_VALUE);
  return ['apply', 'delete', 'replace', 'create', 'patch'].includes(verb) && !isDryRun(rest) ? [infraAsk(`kubectl ${verb}`)] : [];
}

/** helm verbs that change a cluster, unless a dry run. */
function helm(head, args) {
  const { verb, rest } = verbOf(args, HELM_VALUE);
  return ['install', 'upgrade', 'uninstall', 'delete', 'rollback'].includes(verb) && !isDryRun(rest) ? [infraAsk(`helm ${verb}`)] : [];
}

/** The owner request queue belongs to root: a subagent may only list it (`node .../ledger.mjs queue list`). */
function node(head, args, ctx = {}) {
  const at = args.findIndex((a) => /(?:^|[\\/])ledger\.mjs$/i.test(a));
  if (!ctx.isLeaf || at < 0 || args[at + 1] !== 'queue' || onlyLists(args.slice(at + 2))) return [];
  return [D('leaf-queue', 'Owner requests are recorded and closed by root only. Put the evidence in your report instead.')];
}

/** Command name to handler: (head, args) => findings. */
const TOOLS = new Map([
  ['npm', jsPackage], ['pnpm', jsPackage], ['yarn', jsPackage],
  ['cargo', cargo],
  ['twine', twine],
  ['node', node],
  ['gh', gh],
  ['terraform', terraform], ['tofu', terraform],
  ['pulumi', pulumi],
  ['kubectl', kubectl],
  ['helm', helm],
]);

/**
 * Findings for a publish or infrastructure command other than git.
 * @param {string} head command name (lower-case base name)
 * @param {string[]} args its arguments
 * @param {{ isLeaf?: boolean }} [ctx] the evaluation context
 * @returns {{ level: string, rule: string, message: string }[]}
 */
export function analyzeTool(head, args, ctx = {}) {
  return TOOLS.get(head)?.(head, args, ctx) ?? [];
}

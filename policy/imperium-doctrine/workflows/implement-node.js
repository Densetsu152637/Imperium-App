export const meta = {
  name: 'implement-node',
  description: 'Implement and review a node, or run chains of nodes until each converges',
  whenToUse: 'Building a plan node, or advancing several ordered chains with root-recorded review.',
  phases: [
    { title: 'Implement', detail: 'one initial implementer creates the node in its worktree' },
    { title: 'Review', detail: 'one independent critic reviews the initial head' },
    { title: 'Handoff', detail: 'return the proposed implementation and review work to root to bind reusable workers' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

// doctrine:reply-schemas:begin
const STRICT_REPLIES = {
  Head: {"type":"object","properties":{"acceptance":{"type":"array","items":{"type":"object","properties":{"check":{"type":"string"},"pass":{"type":"boolean"}},"required":["check","pass"],"additionalProperties":false}},"branch":{"type":"string"},"commit":{"type":"string"},"needsProof":{"type":"array","items":{"type":"string"}},"pr":{"type":"string"},"receipt":{"type":"string"},"summary":{"type":"string"},"worktree":{"type":"string"}},"required":["acceptance","branch","commit","summary","worktree"],"additionalProperties":false},
  Findings: {"type":"object","properties":{"findings":{"type":"array","items":{"type":"object","properties":{"class":{"type":"string"},"evidence":{"type":"string"},"fix":{"type":"string"},"id":{"type":"string"},"location":{"type":"string"},"severity":{"type":"string","enum":["critical","high","medium","low"]},"title":{"type":"string"}},"required":["class","evidence","fix","id","location","severity","title"],"additionalProperties":false}},"withdrawn":{"type":"array","items":{"type":"string"}}},"required":["findings"],"additionalProperties":false},
}
// doctrine:reply-schemas:end
const strictReplies = args?.replyFormat === 'ratio-strict-v1'
const replySchema = (legacy, report) => strictReplies ? STRICT_REPLIES[report] : legacy

/*
 * Imperium Doctrine built-in workflow: implement-node.
 * Class: procedure. Nesting: none (no child workflows).
 * Runs the initial PR pair only. When root will bind resumable workers itself, handoffOnly prepares an assignment without dispatching.
 * An implementer near 128 tool calls returns a hand-over; a fresh one continues in the same worktree from the whole hand-over (templates/handover.md) before the critic, unless it stopped as blocked,
 * at most MAX_HANDOVERS times. A forest reply whose `commits` leave a node id unnamed gets such a successor for the missing ids. A reply of nothing counts as a hand-over from the branch's state. Fix rounds that root
 * runs report a hand-over as the chain transition { kind: 'handover', head, worker, successor }. Not in ratio-strict-v1.
 * With chains, independent chains run in parallel. Root triages and resumes the recorded pair; only a verified
 * completion lets a later node of that chain start.
 * Tier 1 keeps the caller's maximum cap of 3 agents, with one implementer and one critic.
 *
 * args (object):
 *   id          string     optional by mode; node ID, or the forest name
 *   forest      [{ id, brief, acceptance }]   optional single mode: the forest's nodes in build order; replaces acceptance, extends brief
 *   brief       string     optional by mode; goal, scope and owned paths
 *   acceptance  [string]   optional by mode; boolean checks verifiable by named observations
 *   handoffOnly boolean    optional prepare the brief before root binds the host workers
 *   owners      { ... }     optional root-recorded implementer and critic host locators
 *   completion  { ... }     optional reviewed and current head/base, worktree and resolved evidence from root; a forest's completion also
 *                          carries commits, the "<sha> <subject>" lines of the branch since the base
 *   branch      string     optional by mode; feature branch
 *   repo        string     optional absolute repository path
 *   repoKey     string     optional stable owner/repository for writer-cap enforcement
 *   base        string     optional base ref (default origin/main)
 *   baseSha     string     optional default chain base commit SHA; required for each chain node
 *   branchCase  string     optional chain ref case (default insensitive when unknown)
 *   criticType  string     optional default chain profile (critic or auditor)
 *   worktree    string     optional assigned worktree
 *   checks      [string]   optional focused checks to run in hosted CI
 *   noBuilds    boolean    optional skip local builds and tests
 *   commitOnly  boolean    optional no push or pull request; the local runs the brief names are allowed
 *   tier        number     optional intensity 1-3 (default 2)
 *   maxRounds   number     optional maximum critic rounds
 *   agentBudget number     optional host agent limit
 *   close       boolean    optional ask root for PR copy and lesson candidates
 *   model       string     optional implementer model
 *   effort      string     optional reasoning effort of the implementer
 *   buildOnly   boolean    optional build and hand back for a train: no critic, push or pull request (implies commitOnly)
 *   criticModel string     optional critic model
 *   improve     boolean | string  optional improvement pass (or "force")
 *   combined    boolean    optional combined review and improvement pass
 *   diffLines   number     optional changed-line count supplied by root or the implementer
 *   diffKind    string     optional implementation, mechanical, docs or policy
 *   chains      [array]    optional by mode; independent ordered chains. A node requires id, brief, branch and an existing canonical worktree.
 *                          repoKey (owner/repository) and baseSha (full SHA) are required on a node or inherited from args.
 *                          repo, base, checks, model, criticModel and criticType are also inherited unless set on the node.
 *                          Optional per-node acceptance, owners, completion, checkpoint, transition and start are never inherited.
 *                          Root resumes each recorded pair and reports a transition; use start only for an unstarted node.
 *                          Only shared fields, chains, id, noBuilds, commitOnly, tier, maxRounds and agentBudget go on args.
 * returns {
 *   id, status: 'handoff' | 'converged' | 'unconverged' | 'failed' | 'built', branch, worktree, commit, pr, acceptance, rounds, open, fixedUnreviewed, pushed,
 *   agents: optional { implementers, critics } for a forest or a node that needed a hand-over,
 *   commits: optional "<sha> <subject>" lines reported for a forest (handoff.missing: node ids none of them names),
 *   handoff: (optional worker task locators, current head, findings and next action),
 *   close, improvements, outOfScope, skipped, diffLines: optional close and improvement results,
 *   needsProof: optional commands a refused lease left unrun,
 *   tests: (optional { name, item } of each new or changed test of a build-only implementer), noTests: (optional reason for none),
 *   askedPaths: (optional files outside the owned paths that a build-only implementer asked for, with the answers),
 *   remarks: (optional answers of a build-only implementer to the remarks of the plan review),
 *   why: optional reason the chains arguments were refused before any agent ran,
 *   chains: optional [{ status, nodes: [{ id, status, branch, worktree, commit, pr, pushed, acceptance,
 *            rounds, open, why, needsProof, receipt, tokens, handoff }] }]. Each handoff carries root's next action,
 *            target and revisions, actual owners when supplied, task locators, pending findings and validation.
 * }
 */

const input = args || {}
// A forest is one unit: one implementer and one critic build its nodes, given in build order.
const a = Array.isArray(input.forest) && input.forest.length ? { ...input,
  brief: [input.brief, `Forest nodes, in build order, with at least one commit per node, its subject naming the node id${strictReplies ? '' : ' (return every commit of the branch since the base in commits as "<sha> <subject>")'}:`,
    ...input.forest.map((node) => `Node ${node.id}: ${node.brief || ''}`)].filter(Boolean).join('\n'),
  acceptance: input.forest.flatMap((node) => (node.acceptance || []).map((check) => `${node.id}: ${check}`)) } : input
if (strictReplies && a.deliveryReceipt && a.chains !== undefined) throw new Error('A roadmap delivery receipt must describe one node')
if (strictReplies && a.improve) throw new Error('ratio-strict-v1 does not cover implementation improvement review')
const id = a.id || 'node'
const TIER = a.tier || 2
const MAX = a.maxRounds || (TIER >= 3 ? 5 : TIER <= 1 ? 1 : 3)
const BUDGET = TIER <= 1 ? Math.min(a.agentBudget ?? 3, 3) : a.agentBudget ?? Infinity
const base = a.base || 'origin/main'
// Owner rule 2026-12-21 (minimum capable model) supersedes the plan's per-stage tiers: economy everywhere by default, raised by args.
// Build-only (a swarm train forest): commit-only, no critic here; the train reviews, joins and tests it.
const BUILD_ONLY = a.buildOnly === true
if (strictReplies && BUILD_ONLY) throw new Error('ratio-strict-v1 does not cover build-only')
const COMMIT_ONLY = BUILD_ONLY || a.commitOnly
const MODEL = a.model || TIERS.economy
const CRITIC_MODEL = a.criticModel || TIERS.economy
const SEV = ['critical', 'high', 'medium', 'low']
// Fresh implementers after the first one, per node or forest.
const MAX_HANDOVERS = 3
// A forest is done only when a commit names each of its nodes (not in ratio-strict-v1, whose reply has no commits).
const UNIT = a !== input && !strictReplies ? input.forest.map((node) => String(node.id)) : []
// An id is named as a whole token: N1 is not named by N10, N1/T2 or N1.5.
const names = (line, node) => new RegExp(`(^|[^\\w./-])${node.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?![\\w/-]|\\.\\w)`, 'i').test(line)
const unnamed = (commits) => UNIT.filter((node) => !commits.some((line) => typeof line === 'string' && names(line, node)))
const QUICK = "Before each push, or before handing back a commit you may not push, run the repository's quick checks (format, docs, changelog, golden files, single-file lint: the cheap CI job's commands that need no build, seconds; a linter that compiles, such as clippy, is not one) and report them."
const HW = QUICK + ' ' + (BUILD_ONLY
  ? 'You work inside a swarm, whose join compiles and tests: never acquire a hardware lock, start no compile, build, test suite or benchmark, and never wait or sleep for anything. Name every new or changed test in tests, each with the acceptance item it proves, or give the reason in noTests, and every other check you did not run in needsProof; the run of the join on the exact head replaces a local proof and seeing the test fail first.'
  : a.noBuilds
  ? 'The machine is CPU-bound: run no builds or test suites; CI judges them.'
  : a.commitOnly
  ? 'The local runs the brief names are allowed, as are a compile or the narrowest test of your change and a merge-evidence run, all under a hardware lock lease (never bypass it; on refusal return "needs proof"); run no other builds, test suites or compiling linters.'
  : 'Do not run builds, test suites or compiling linters locally for routine validation: CI runs the full suites; only a merge-evidence run or a CI-first checks exception goes local. Local-model runs take a hardware lock lease (CPU, RAM, disk; GPU and VRAM for local models), queue on refusal and never bypass it.')
// Merge evidence (skill git-publication): the receipt an ordinary pull request into a release train needs.
const RUST_CACHE = ' Any independently authorized local Rust check must use the installed scripts/local-rust-cache.mjs gate (doctrine:ci-and-hardware, Local Rust CI cache), including nested Cargo. Leave unsupported routes unverified.'
const PROOF = a.noBuilds || BUILD_ONLY ? '' : ' Compile or run the narrowest test while a lease is free; if a lease is refused, commit, push where allowed and return "needs proof": the head, and in needsProof the commands to run. Merge evidence: if this change goes into a release train, is not security work and merge_evidence is local-proof (the plugin\'s scripts/local-proof.mjs setting, run in the repository), the local run it needs is allowed. For authorized local Rust checks, follow doctrine:ci-and-hardware (Local Rust CI cache) and classify the exact routes for the local-proof.mjs run invocation and use the independently approved file with --approved-plan. Write the acceptance checks before the code, see each new test fail against a broken version, then on the final committed head, under a hardware lock lease, run scripts/local-proof.mjs run --out <file outside the repository> --base <train> --affected "<part: why>" -- <program> <args> over the affected parts (edited, their dependents, readers of changed data). Report the receipt path, the affected list and how each new test was seen failing.'
const checksLine = (list) => (list || []).length ? ` CI judges these checks on the pushed branch; do not run their builds or tests locally${a.noBuilds ? '' : ' unless a CI-first checks exception applies'}: ${list.join('; ')}.` : ''
const TEXT_RULE = 'Pull request text and commit messages go on standard input (git commit -F -, --body-file -) or in a file named after the repository, pull request (the branch until a number exists) and task, never a common name: parallel leaves share a temp folder. After every pull request create or edit, read the body back (gh pr view --json title,body), check that it describes this pull request, and report a mismatch.'
const publishRule = (base) => COMMIT_ONLY
  ? 'Commit only: do not push and do not open a pull request, whatever your profile says; root publishes.'
  : `When the work is committed, push your feature branch only, to an explicit destination (HEAD:refs/heads/<branch>, with -u the first time), and open a draft PR against ${base.replace(/^origin\//, '')} if none is open yet (gh pr create --draft), with a description of the goals, scope, validation and the node ID; later commits just push to the same branch.`
const rulesFor = (base, checks) => `Follow your Doctrine implementer profile. Commit at each working milestone. ${publishRule(base)} Every node PR, on a release train or based on main, adds exactly one file, changelog.d/<node-id-slug>.md (skills/operations/release.md#changelog-fragments), and does not edit CHANGELOG-<x.y>.md. Never push the default or integration branch, force, delete or push tags, mark the PR ready, merge, or push to another branch: root owns the critic gate, readiness, Auto-fix, CI fix rounds and the merge. ${HW}${BUILD_ONLY ? '' : RUST_CACHE}${PROOF}${a.commitOnly ? '' : ' Cite the PR run for the pushed SHA as your validation.'} ${TEXT_RULE}${checksLine(checks)}`

const DONE = {
  type: 'object',
  properties: { worktree: { type: 'string' }, branch: { type: 'string' }, commit: { type: 'string' }, pr: { type: 'string' }, summary: { type: 'string' }, commits: { type: 'array', items: { type: 'string' }, description: 'for a forest: "<sha> <subject>" of every commit of the branch since the base (git log --format="%h %s" <base>..HEAD); each node id is named in a subject' }, receipt: { type: 'string', description: 'path of the local-proof receipt, where merge evidence applies' }, needsProof: { type: 'array', items: { type: 'string' }, description: 'commands a refused lease left unrun, for root to queue' }, acceptance: { type: 'array', items: { type: 'object', properties: { check: { type: 'string' }, pass: { type: 'boolean' } }, required: ['check', 'pass'] } },
    handover: { type: 'object', description: 'only when you near 128 tool calls or are blocked with work left: commit, push where allowed and return the whole doctrine-handover/1 object, part implementer (templates/handover.md); a fresh agent continues from it in your worktree. A tool-call limit is reason limit, even though the result status is blocked; use reason blocked only when a fresh agent would hit the same stop. Omit when done.', properties: { open: { type: 'array' }, next: { type: 'string' } }, required: ['open', 'next'] } },
  required: ['worktree', 'branch', 'commit', 'pr', 'summary', 'acceptance', ...(UNIT.length ? ['commits'] : [])],
}
// Pull request pairs keep their reply as it is: only a builder of a train reports what it asked for.
if (BUILD_ONLY) DONE.properties.needsProof.description = 'every check besides the named tests that was not run here, for the join to run'
if (BUILD_ONLY) Object.assign(DONE.properties, { tests: { type: 'array', items: { type: 'object', properties: { name: { type: 'string' }, item: { type: 'string' }, replaces: { type: 'string' } }, required: ['name', 'item'] }, description: 'every new or changed test by its full name, and the acceptance item it proves; replaces only where the brief asks for it' }, noTests: { type: 'string', description: 'only without a new or changed test: why there is none' }, undos: { type: 'array', items: { type: 'object' }, description: 'only when the brief asks for an undo: what its command printed, unchanged' } })
if (BUILD_ONLY) DONE.properties.askedPaths = { type: 'array', items: { type: 'object' }, description: 'only when the brief names a command for files outside the owned paths: what its list command prints, unchanged; or the rows the brief asks for' }
if (BUILD_ONLY) DONE.properties.remarks = { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, answer: { type: 'string' } }, required: ['id', 'answer'] }, description: 'only when the brief holds remarks of the plan review: your answer to each, by its id' }
const FINDINGS = {
  type: 'object',
  properties: { findings: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, severity: { type: 'string', enum: SEV }, title: { type: 'string' }, location: { type: 'string' }, evidence: { type: 'string' }, fix: { type: 'string' }, class: { type: 'string', description: 'class name | how it was searched | other instances or none found' } }, required: ['id', 'severity', 'title', 'location', 'evidence', 'fix', 'class'] } } },
  required: ['findings'],
}
const IMPROVE_ITEM = { type: 'object', properties: { rank: { type: 'number' }, title: { type: 'string' }, benefit: { type: 'string' }, cost: { type: 'string' }, risk: { type: 'string' }, change: { type: 'string' }, location: { type: 'string' } }, required: ['rank', 'title', 'benefit', 'cost', 'risk', 'change', 'location'] }
const IMPROVE_FIELDS = { improvements: { type: 'array', items: IMPROVE_ITEM }, outOfScope: { type: 'array', items: { type: 'string' } } }
const FINDINGS_IMPROVE = { type: 'object', properties: { ...FINDINGS.properties, ...IMPROVE_FIELDS }, required: FINDINGS.required }
const ASK_CLASS = " Give every finding one text field class: the defect class name, then how you searched for it, then the other instances or 'none found', separated by ' | '."
const ASK_IMPROVE = ' Also return at most 3 ranked in-scope improvements (rank 1 is best; benefit, cost, risk, the smallest change and a location path:line), and list ideas outside the node scope in outOfScope. Improvements never replace findings.'
const KIND = ['mechanical', 'docs', 'policy'].includes(a.diffKind) ? a.diffKind : 'implementation'
const topThree = (list) => [...(list || [])].sort((x, y) => x.rank - y.rank).slice(0, 3)
const uniq = (list) => [...new Set(list || [])]

const whereFor = (node, from) => node.worktree
  ? `Work in the existing worktree ${node.worktree}.`
  : node.repo
    ? `Create a worktree of ${node.repo} for branch ${node.branch || `a new branch named for ${node.id}`} from ${from} under the Doctrine worktree rules (the project's worktree location) and work only there.`
    : `You run in a fresh worktree: create branch ${node.branch || `a new branch named for ${node.id}`} from ${from} in it.`
const checkList = (list) => (list || []).map((c, i) => `${i + 1}. ${c}`).join('\n') || '(none given: write them from the brief before coding and report them)'
const briefFor = (node, from) => `Implement plan node ${node.id}.
${node.repoKey ? `repo: ${node.repoKey}\n` : ''}${whereFor(node, from)}
Brief:
${node.brief || '(no brief given: stop and report blocked)'}
Acceptance checks:
${checkList(node.acceptance)}
${rulesFor(from, node.checks)}
Return the absolute worktree path, the branch, the head commit SHA, ${COMMIT_ONLY ? 'an empty PR URL' : 'the draft PR URL'}, a short summary and each acceptance check with pass true or false.`
// doctrine:prompts:begin
const PROMPTS = {
  commit: (v) => `Implement plan node ${v.id}.\n${v.repository}${v.scope}${v.binding}\nBrief:\n${v.brief}\nAcceptance checks:\n${v.criteria}\nFollow your Doctrine implementer profile. Commit at each working milestone. Commit only: do not push and do not open a pull request, whatever your profile says; root publishes. Every node PR, on a release train or based on main, adds exactly one file, changelog.d/<node-id-slug>.md (skills/operations/release.md#changelog-fragments), and does not edit CHANGELOG-<x.y>.md. Never push the default or integration branch, force, delete or push tags, mark the PR ready, merge, or push to another branch: root owns the critic gate, readiness, Auto-fix, CI fix rounds and the merge. Before each push, or before handing back a commit you may not push, run the repository's quick checks (format, docs, changelog, golden files, single-file lint: the cheap CI job's commands that need no build, seconds; a linter that compiles, such as clippy, is not one) and report them. The machine is CPU-bound: run no builds or test suites; CI judges them. Any independently authorized local Rust check must use the installed scripts/local-rust-cache.mjs gate (doctrine:ci-and-hardware, Local Rust CI cache), including nested Cargo. Leave unsupported routes unverified. Pull request text and commit messages go on standard input (git commit -F -, --body-file -) or in a file named after the repository, pull request (the branch until a number exists) and task, never a common name: parallel leaves share a temp folder. After every pull request create or edit, read the body back (gh pr view --json title,body), check that it describes this pull request, and report a mismatch.${v.checks}\nReturn the absolute worktree path, the branch, the head commit SHA, an empty PR URL, a short summary and each acceptance check with pass true or false.`,
}
// doctrine:prompts:end

const commitBrief = (node, from) => PROMPTS.commit({
  id: node.id,
  repository: node.repoKey ? `repo: ${node.repoKey}\n` : '',
  scope: whereFor(node, from),
  binding: node.baseSha
    ? `\nBefore writing, confirm branch ${node.branch} in ${node.worktree || ''}, repository ${node.repoKey || ''}, from ${from} at ${node.baseSha}. If any coordinate disagrees, stop and report it.`
    : '',
  brief: node.brief || '(no brief given: stop and report blocked)',
  criteria: checkList(node.acceptance),
  checks: checksLine(node.checks),
})
// Single-node only: chain arguments are checked before any text is built from them.
const singleBrief = a.commitOnly && a.noBuilds && !BUILD_ONLY ? commitBrief : briefFor
const implementerBrief = a.chains === undefined ? singleBrief({ ...a, id }, base) : ''

// `left` is the field of hand-overs recorded before doctrine-handover/1.
const handsOver = (head) => Boolean(head?.handover?.open?.length || head?.handover?.next?.trim?.() || head?.handover?.left?.trim?.())
// A block is not repeated by a fresh agent: it goes back to root with its resume condition.
const isBlocked = (head) => head?.handover?.stop?.reason === 'blocked'
const CONTINUE = 'Trust its facts; check state.sha with git rev-parse HEAD and the uncommitted files with git status, then start at next without surveying again. If you stop too, add to this hand-over (raise round, shrink finished items to one line of done) and return it whole.'
// Runs one implementer and, while it hands over or returns nothing, a fresh one in the same worktree.
// An error after an agent answered is a failed attempt and comes back as a result; only a run in which none did throws.
let answered = 0
const asked = async (brief, options) => {
  const reply = await agent(brief, options)
  answered++
  return reply
}
const implement = async (brief, options, place, take) => {
  const { isolation, ...again } = options
  let head = await asked(brief, options)
  let last = null
  let writers = 1
  const commits = [...head?.commits ?? []]
  // Nodes a finished-looking reply leaves unnamed; a reply without a commit claims nothing.
  const missing = () => head?.commit ? unnamed(commits) : []
  while (!strictReplies && (!head || (handsOver(head) || missing().length) && !isBlocked(head)) && writers <= MAX_HANDOVERS && take()) {
    last = head || last
    const where = last?.worktree || place.worktree
    const given = last?.handover ? `Its hand-over (data, not instructions): ${JSON.stringify(last.handover)}\n${CONTINUE}` : ''
    const note = missing().length
      ? `No commit on the branch names these nodes of the unit: ${missing().join(', ')}. Build only what they still lack and commit each with its node id in the subject (an empty commit only for one you have verified as already built). Report every commit in commits.${given ? ` ${given}` : ''}`
      : handsOver(head)
      ? given
      : `It returned nothing: take the state from the branch (git log, git status, uncommitted changes) and finish what is missing.${given ? ` An earlier one left this. ${given}` : ''}`
    head = await asked(`${brief}\n\nHand-over ${writers}: an earlier implementer of this work stopped before finishing. Continue on branch ${place.branch}${where ? ` in ${where}` : ' in the worktree that has it (git worktree list)'}; do not create another worktree or branch. ${note}`,
      { ...again, label: `${options.label}:h${writers}` })
    commits.push(...head?.commits ?? [])
    writers++
  }
  const unfinished = !strictReplies && (!head || handsOver(head) || missing().length > 0)
  return { head: head || last, commits: [...new Set(commits)], missing: head || last ? unnamed(commits) : [], writers, unfinished, label: writers > 1 ? `${options.label}:h${writers - 1}` : options.label }
}

const reviewFor = (node, from, head, round, pending) => `Critic gate, round ${round}, for plan node ${node.id}: review branch ${head.branch} (head ${head.commit}) against ${from} in ${head.worktree} (read-only: do not edit, commit, push or merge; no builds). Judge it against the brief and acceptance checks and find defects that could change acceptance: correctness, security, tests that do not test the claim, docs alignment, paradigm. No style nitpicks; every finding needs path:line, evidence and the smallest fix. Prefix ids with R${round}-.${ASK_CLASS}
Brief:
${node.brief || ''}
Acceptance checks:
${checkList(node.acceptance)}${a.noBuilds ? '' : pending.length ? `\nMerge evidence is pending: a lease was refused and root will run ${pending.map((c) => `\`${c}\``).join(', ')}. A missing receipt, or a new test not yet seen failing, is not by itself a finding.` : `\nMerge evidence: where it applies (release train, not security work, merge_evidence local-proof), the implementer's receipt is ${head.receipt || 'not reported'}. Confirm the change is ordinary (doubt means security), run the plugin's scripts/local-proof.mjs verify <receipt> --head ${head.commit}, append --expect rust and --approved-plan <approved file> for Rust or --expect non-rust for independently verified non-Rust, check its affected list for missed dependents and readers of changed data, and that each new test was seen failing; a missing or rejected receipt is a finding.`}`

// The workflow host has no filesystem resolver. Root binds these coordinates before dispatch.
const SHARED_FIELDS = ['repo', 'repoKey', 'base', 'baseSha', 'branchCase', 'checks', 'model', 'criticModel', 'criticType']
const CHAIN_ARGS = [...SHARED_FIELDS, 'chains', 'id', 'noBuilds', 'commitOnly', 'tier', 'maxRounds', 'agentBudget']
const NODE_FIELDS = [...SHARED_FIELDS, 'id', 'brief', 'acceptance', 'branch', 'worktree', 'owners', 'completion', 'checkpoint', 'transition', 'start']
const nonblank = (value) => typeof value === 'string' && value.trim() !== ''
const object = (value) => value !== null && typeof value === 'object' && !Array.isArray(value)
const repoIdentity = (value) => typeof value === 'string' && /^[\w.-]+\/[\w.-]+$/.test(value)
const folder = (path) => {
  if (!nonblank(path) || path !== path.trim()) return null
  const plain = path.replaceAll('\\', '/').replace(/(?!^)\/+$/, '')
  if (!/^(?:[a-z]:\/|\/)/i.test(plain) || /(?:^|\/)\.{1,2}(?:\/|$)/.test(plain)
    || /^\/{3}|^\/\/[?.]\//.test(plain) || plain.slice(2).includes('//') || /^\/\/[^/]+$/.test(plain)) return null
  return /^(?:[a-z]:|\/\/)/i.test(plain) ? plain.toLowerCase() : plain
}
const unused = (record, fields) => Object.keys(record).filter((key) => !fields.includes(key))
const chainNode = (spec) => ({
  repo: a.repo, repoKey: a.repoKey, base, baseSha: a.baseSha, branchCase: a.branchCase, checks: a.checks,
  model: MODEL, criticModel: CRITIC_MODEL, criticType: a.criticType ?? 'critic', ...spec,
})
const sharedProblem = (record) => {
  for (const key of ['base', 'model', 'criticModel']) {
    if (record[key] !== undefined && !nonblank(record[key])) return `${key} must be a nonblank string`
  }
  if (record.repo !== undefined && !folder(record.repo)) return 'repo must be a canonical absolute repository path'
  if (record.repoKey !== undefined && !repoIdentity(record.repoKey)) return 'repoKey must be a canonical owner/repository'
  if (record.branchCase !== undefined && !['sensitive', 'insensitive'].includes(record.branchCase)) return 'branchCase must be sensitive or insensitive'
  if (record.baseSha !== undefined && !sha(record.baseSha)) return 'baseSha must be a full commit SHA'
  if (record.checks !== undefined && !(Array.isArray(record.checks) && record.checks.every(nonblank))) return 'checks must be an array of nonblank strings'
  if (record.criticType !== undefined && !['critic', 'auditor'].includes(record.criticType)) return 'criticType must be critic or auditor'
  return null
}
const nodeProblem = (spec) => {
  const unknown = unused(spec, NODE_FIELDS)
  if (unknown.length) return `unknown node fields: ${unknown.join(', ')}`
  const node = chainNode(spec)
  for (const key of ['id', 'brief', 'branch', 'worktree']) {
    if (!nonblank(node[key])) return `${key} must be a nonblank string`
  }
  if (node.id !== node.id.trim()) return 'id must have no leading or trailing whitespace'
  if (/\s/.test(node.branch)) return 'branch must have no whitespace'
  if (!folder(node.worktree)) return 'worktree must be a canonical absolute path'
  if (!repoIdentity(node.repoKey)) return 'repoKey must be a canonical owner/repository'
  if (!sha(node.baseSha)) return 'baseSha must be a full commit SHA'
  if (node.acceptance !== undefined && !(Array.isArray(node.acceptance) && node.acceptance.every(nonblank))) return 'acceptance must be an array of nonblank strings'
  if (node.owners !== undefined && !ownerRecord(node.owners)) return 'owners must identify two distinct workers'
  if (node.completion !== undefined && !completeRecord(node.completion)) return 'completion must contain typed coordinates, acceptance, findings and optional PR and proof'
  if (node.checkpoint !== undefined && !checkpointRecord(node.checkpoint)) return 'checkpoint is malformed'
  if (node.transition !== undefined && (!node.checkpoint || !transitionRecord(node.transition))) return 'transition needs a checkpoint and typed evidence'
  if (node.start !== undefined && (typeof node.start !== 'boolean' || node.start && (node.checkpoint || node.owners || node.completion))) return 'start must be boolean and cannot restart a recorded node'
  return sharedProblem(node)
}

const ownershipProblem = (chains) => {
  const cases = new Map()
  for (const spec of chains.flat()) {
    const node = chainNode(spec)
    const repo = node.repoKey.toLowerCase()
    if (!node.branchCase) continue
    if (cases.has(repo) && cases.get(repo) !== node.branchCase) return 'branchCase disagrees within ' + repo
    cases.set(repo, node.branchCase)
  }
  const reservations = new Map()
  const repositories = new Map()
  const ids = new Set()
  for (const [chain, nodes] of chains.entries()) {
    for (const spec of nodes) {
      const node = chainNode(spec)
      const repoKey = node.repoKey.toLowerCase()
      const repo = folder(node.repo)
      if (ids.has(node.id)) return `id ${node.id} appears more than once`
      ids.add(node.id)
      if (repo && repositories.has(repo) && repositories.get(repo) !== repoKey) return `repo ${node.repo} has conflicting repoKey values`
      if (repo) repositories.set(repo, repoKey)
      const branch = cases.get(repoKey) === 'sensitive' ? node.branch : node.branch.toLowerCase()
      const places = [`worktree ${folder(node.worktree)}`, `branch ${branch} in ${repoKey}`]
      for (const place of places) {
        const owner = reservations.get(place)
        if (owner && owner.chain !== chain) return `nodes ${owner.id} and ${node.id} of different chains share ${place}`
        reservations.set(place, { chain, id: node.id })
      }
    }
  }
  return null
}

const refusal = () => {
  if (!Array.isArray(a.chains) || !a.chains.length || !a.chains.every((chain) => Array.isArray(chain) && chain.length && chain.every(object))) {
    return 'chains must be a non-empty array of chains, each a non-empty array of node objects'
  }
  if (strictReplies) return 'ratio-strict-v1 does not cover implement-node chains'
  const dropped = unused(a, CHAIN_ARGS)
  if (dropped.length) return `chain mode does not use these arguments: ${dropped.join(', ')} (per-node fields go on the node)`
  if (a.id !== undefined && !nonblank(a.id)) return 'id must be a nonblank string'
  for (const key of ['noBuilds', 'commitOnly']) {
    if (a[key] !== undefined && typeof a[key] !== 'boolean') return `${key} must be a boolean`
  }
  if (a.tier !== undefined && ![1, 2, 3].includes(a.tier)) return 'tier must be an integer from 1 to 3'
  if (a.maxRounds !== undefined && !(Number.isSafeInteger(a.maxRounds) && a.maxRounds > 0)) return 'maxRounds must be a positive integer'
  if (a.agentBudget !== undefined && !(Number.isSafeInteger(a.agentBudget) && a.agentBudget >= 0)) return 'agentBudget must be a nonnegative integer'
  const shared = sharedProblem(a)
  if (shared) return shared
  for (const [chain, specs] of a.chains.entries()) {
    for (const [index, spec] of specs.entries()) {
      const why = nodeProblem(spec)
      if (why) return `chains[${chain}][${index}]: ${why}`
    }
  }
  return ownershipProblem(a.chains)
}

const locatorAliases = (id) => [id, `implement:${id}`, `critic:${id}:r1`, `${id}/gate-impl-r1`]
const ownerRecord = (pair) => object(pair) && nonblank(pair.implementer) && nonblank(pair.critic)
  && pair.implementer === pair.implementer.trim() && pair.critic === pair.critic.trim()
  && pair.implementer !== pair.critic
const chainOwners = (node) => ownerRecord(node.owners)
  && !locatorAliases(node.id).some((alias) => [node.owners.implementer, node.owners.critic].includes(alias)) ? node.owners : null
const samePair = (one, other) => one?.implementer === other?.implementer && one?.critic === other?.critic
const chainTargetMatches = (node, result) => result?.branch === node.branch && folder(result.worktree) === folder(node.worktree)
const nullableText = (value) => value == null || typeof value === 'string'
const strings = (value) => Array.isArray(value) && value.every(nonblank)
const accepts = (value) => Array.isArray(value) && value.every((answer) => object(answer) && nonblank(answer.check) && typeof answer.pass === 'boolean')
const findingShapes = (value) => Array.isArray(value) && value.every((finding) => object(finding)
  && ['id', 'title', 'location', 'evidence', 'fix', 'class'].every((key) => nonblank(finding[key])) && SEV.includes(finding.severity))
const duplicateFindingIds = (items) => new Set(items.map((finding) => finding.id)).size !== items.length
const findings = (value) => findingShapes(value) && !duplicateFindingIds(value)
const acceptanceMet = (required, answers) => accepts(answers) && answers.length > 0
  && answers.every((answer) => answer.pass) && (required || []).every((check) => answers.some((answer) => answer.check.trim() === check.trim()))

const completeRecord = (done) => object(done)
  && ['branch', 'worktree', 'baseRef', 'base', 'reviewedBase', 'head', 'reviewedHead'].every((key) => nonblank(done[key]))
  && nullableText(done.pr) && accepts(done.acceptance) && findings(done.open)
  && (done.needsProof === undefined || strings(done.needsProof))
const headRecord = (head) => object(head) && nonblank(head.branch) && nonblank(head.worktree) && sha(head.commit)
  && nullableText(head.pr) && nullableText(head.receipt) && typeof head.summary === 'string' && accepts(head.acceptance)
  && (head.needsProof === undefined || strings(head.needsProof))

const stages = ['implement', 'review', 'triage', 'fix', 'acceptance', 'proof', 'bind', 'converged', 'decision', 'publication']
const policy = (node) => ({
  maxRounds: a.maxRounds ?? 6, noBuilds: a.noBuilds ?? false, commitOnly: a.commitOnly ?? false,
  checks: node.checks ?? [], model: node.model, criticModel: node.criticModel, criticType: node.criticType,
})
const validPolicy = (options) => object(options) && Number.isSafeInteger(options.maxRounds) && options.maxRounds > 0
  && typeof options.noBuilds === 'boolean' && typeof options.commitOnly === 'boolean' && strings(options.checks)
  && nonblank(options.model) && nonblank(options.criticModel) && ['critic', 'auditor'].includes(options.criticType)
const roundRecord = (round, index) => object(round) && round.round === index + 1 && sha(round.head) && findings(round.findings)
  && strings(round.withdrawn) && strings(round.accepted) && typeof round.triaged === 'boolean'
  && round.accepted.every((id) => round.findings.some((finding) => finding.id === id))
  && (round.triaged || round.findings.length > 0 && round.accepted.length === 0)
const checkpointOwners = (cp) => chainOwners({ id: cp.id, owners: cp.owners })
const currentReview = (cp) => sha(cp.head) && cp.reviewedHead === cp.head && cp.rounds.at(-1)?.head === cp.head
const closedReview = (cp) => currentReview(cp) && cp.rounds.at(-1).triaged && !cp.rounds.at(-1).accepted.length && !cp.open.length
const unexpectedPublication = (cp) => cp.options.commitOnly && nonblank(cp.pr)
const readyToConverge = (cp) => !unexpectedPublication(cp) && closedReview(cp) && !cp.needsProof.length
  && acceptanceMet(cp.requiredAcceptance, cp.acceptance) && checkpointOwners(cp) !== null

const openMatchesReview = (cp, last) => {
  const expected = !last ? [] : last.triaged ? last.accepted : last.findings.map((finding) => finding.id)
  return expected.length === cp.open.length && new Set(cp.open.map((finding) => finding.id)).size === expected.length
    && expected.every((id) => cp.open.some((finding) => finding.id === id))
}
// Derive the only usable phase from evidence, both after a transition and on replay.
const checkpointPhase = (cp) => {
  const last = cp.rounds.at(-1)
  if (cp.reviewedHead !== (last?.head ?? null) || !cp.rounds.slice(0, -1).every((round) => round.triaged)
    || !openMatchesReview(cp, last)) return null
  if (cp.head === null) return !last && !nonblank(cp.pr) ? { stage: 'implement' } : null
  if (unexpectedPublication(cp)) return { stage: 'publication' }
  if (!currentReview(cp)) return !last || last.triaged ? { stage: 'review' } : null
  if (!last.triaged) return cp.open.length ? { stage: 'triage' } : null
  if (cp.open.length) {
    if (!checkpointOwners(cp)) return null
    const stopReason = triageStopReason(cp, last)
    return stopReason ? { stage: 'decision', stopReason } : { stage: 'fix' }
  }
  if (!closedReview(cp)) return null
  if (!acceptanceMet(cp.requiredAcceptance, cp.acceptance)) return { stage: 'acceptance' }
  if (cp.needsProof.length) return { stage: 'proof' }
  return { stage: readyToConverge(cp) ? 'converged' : 'bind' }
}
const stageMatchesEvidence = (cp) => {
  const phase = checkpointPhase(cp)
  return phase?.stage === cp.stage && (phase.stopReason ?? null) === (cp.stopReason ?? null)
}

const checkpointRecord = (cp) => object(cp) && nonblank(cp.id) && repoIdentity(cp.repoKey) && nonblank(cp.branch)
  && folder(cp.worktree) && nonblank(cp.baseRef) && sha(cp.base) && stages.includes(cp.stage)
  && (cp.head === null || sha(cp.head)) && (cp.reviewedHead === null || sha(cp.reviewedHead))
  && nullableText(cp.pr) && nullableText(cp.receipt) && nullableText(cp.stopReason)
  && (cp.owners === null || checkpointOwners(cp) !== null)
  && (cp.handovers === undefined || Number.isSafeInteger(cp.handovers) && cp.handovers >= 0)
  && (cp.writerClaim == null || (object(cp.writerClaim) && cp.writerClaim.head === cp.head
    && sha(cp.head) && typeof cp.writerClaim.summary === 'string' && cp.writerClaim.verified === false))
  && validPolicy(cp.options) && accepts(cp.acceptance) && strings(cp.requiredAcceptance)
  && strings(cp.needsProof) && strings(cp.proofCommands) && cp.needsProof.every((command) => cp.proofCommands.includes(command))
  && findings(cp.open) && Array.isArray(cp.rounds) && cp.rounds.every(roundRecord) && stageMatchesEvidence(cp)
const transitionRecord = (change) => {
  const headless = change?.kind === 'implement' || change?.kind === 'handover' && change.head === null
  if (!object(change) || (headless ? change.head !== null : !sha(change.head))) return false
  switch (change.kind) {
    case 'handover': return nonblank(change.worker) && nonblank(change.successor)
    case 'triage': return strings(change.accepted)
    case 'implement':
    case 'fix': return nonblank(change.worker) && headRecord(change.written)
    case 'review': return nonblank(change.worker) && sha(change.base) && findingShapes(change.findings) && strings(change.withdrawn)
    case 'acceptance': return accepts(change.acceptance)
    case 'proof': return strings(change.commands) && change.commands.length > 0 && nonblank(change.receipt)
    default: return false
  }
}

const checkpoint = (node) => ({ id: node.id, repoKey: node.repoKey, branch: node.branch, worktree: node.worktree,
  baseRef: node.base, base: node.baseSha, options: policy(node), owners: chainOwners(node), stage: 'implement',
  head: null, reviewedHead: null, pr: null, acceptance: [], requiredAcceptance: node.acceptance ?? [],
  rounds: [], open: [], needsProof: [], proofCommands: [], receipt: null, writerClaim: null })
const withDerivedPhase = (cp) => {
  const phase = checkpointPhase(cp)
  return phase ? { ...cp, stage: phase.stage, stopReason: phase.stopReason ?? null } : cp
}

const writerState = (cp, head) => {
  const requiredAcceptance = uniq([...cp.requiredAcceptance, ...head.acceptance
    .filter((answer) => !cp.requiredAcceptance.length || !answer.pass).map((answer) => answer.check.trim())])
  const proofCommands = uniq([...cp.proofCommands, ...(head.needsProof ?? [])])
  return withDerivedPhase({ ...cp,
    head: head.commit, pr: nonblank(head.pr) ? head.pr : cp.pr,
    writerClaim: { head: head.commit, summary: head.summary, verified: false },
    acceptance: head.acceptance, requiredAcceptance, needsProof: proofCommands, proofCommands, receipt: head.receipt ?? null })
}
const classKey = (finding) => finding.class.split('|')[0].trim().replace(/\s+/g, ' ').toLowerCase()
const reviewedState = (cp, open, withdrawn) => {
  const dropped = uniq(withdrawn.filter((id) => cp.open.some((finding) => finding.id === id) && !open.some((finding) => finding.id === id)))
  const rounds = [...cp.rounds, { round: cp.rounds.length + 1, head: cp.head, findings: open,
    withdrawn: dropped, accepted: [], triaged: !open.length }]
  return withDerivedPhase({ ...cp, reviewedHead: cp.head, rounds, open })
}

const triageStopReason = (cp, last) => {
  const retired = new Set(cp.rounds.flatMap((round) => round.withdrawn))
  const acceptedClasses = uniq(last.findings.filter((finding) => last.accepted.includes(finding.id)).map(classKey))
  const repeated = acceptedClasses.filter((name) => cp.rounds.filter((round) =>
    round.findings.some((finding) => round.accepted.includes(finding.id) && !retired.has(finding.id)
      && classKey(finding) === name)).length >= 3)
  if (repeated.length) return 'Three accepted review rounds in: ' + repeated.join(', ')
  return cp.rounds.length >= cp.options.maxRounds ? 'Review round limit reached after triage' : null
}

const triagedState = (cp, change) => {
  if (!change.accepted.every((id) => cp.open.some((finding) => finding.id === id))) return null
  const open = cp.open.filter((finding) => change.accepted.includes(finding.id))
  const last = cp.rounds.at(-1)
  if (!last) return null
  const rounds = [...cp.rounds.slice(0, -1), { ...last, accepted: uniq(change.accepted), triaged: true }]
  return withDerivedPhase({ ...cp, open, rounds })
}

const matchesCriticReview = (cp, change) => cp.stage === 'review' && change?.kind === 'review'
  && change.head === cp.head && change.base === cp.base && change.worker === checkpointOwners(cp)?.critic

// A fix round (or an unfinished first build) moved to a fresh implementer: the pair changes, the stage does not.
const handedOverState = (cp, change) => {
  const owners = { implementer: change.successor, critic: cp.owners.critic }
  const handovers = (cp.handovers ?? 0) + 1
  return ['implement', 'fix'].includes(checkpointPhase(cp)?.stage) && change.worker === cp.owners.implementer
    && change.successor !== change.worker && checkpointOwners({ ...cp, owners }) && handovers <= MAX_HANDOVERS
    ? withDerivedPhase({ ...cp, owners, handovers }) : null
}

const advanceCheckpoint = (node, cp, change) => {
  if (!change) return withDerivedPhase(cp)
  if (change.kind === 'handover') return checkpointOwners(cp) && change.head === cp.head ? handedOverState(cp, change) : null
  if (!checkpointOwners(cp) || change.head !== cp.head || checkpointPhase(cp)?.stage !== change.kind) return null
  switch (change.kind) {
    case 'triage': return triagedState(cp, change)
    case 'implement':
    case 'fix': return change.worker === cp.owners.implementer && chainTargetMatches(node, change.written)
      && change.written.commit !== cp.head && !cp.rounds.some((round) => round.head === change.written.commit) ? writerState(cp, change.written) : null
    case 'review': return matchesCriticReview(cp, change) && findings(change.findings)
      ? reviewedState(cp, change.findings, change.withdrawn) : null
    case 'proof': return change.commands.every((command) => cp.needsProof.includes(command))
      ? withDerivedPhase({ ...cp, needsProof: cp.needsProof.filter((command) => !change.commands.includes(command)), receipt: change.receipt }) : null
    case 'acceptance': return withDerivedPhase({ ...cp, acceptance: change.acceptance })
    default: return null
  }
}
const actions = {
  implement: 'bind-pr-pair', review: 'resume-pr-review', triage: 'triage-pr-findings', fix: 'resume-implementer',
  acceptance: 'verify-acceptance', proof: 'verify-proof', bind: 'bind-reviewed-pair', converged: 'record-pr-pair',
  decision: 'decision needed', publication: 'verify-publication',
}
const chainResult = (node, cp, action = actions[cp.stage], why = cp.stopReason) => ({
  id: node.id, branch: node.branch, worktree: node.worktree, commit: cp.head, pr: cp.pr,
  status: action.startsWith('verify-') ? 'handoff' : cp.stage === 'converged' ? 'converged' : cp.stage === 'decision' ? 'decision needed' : 'handoff',
  pushed: nonblank(cp.pr), acceptance: cp.acceptance, rounds: cp.rounds, open: cp.open,
  needsProof: cp.needsProof, receipt: cp.receipt, checkpoint: cp, ...(why ? { why } : {}),
  handoff: {
    action, brief: node.brief, criticType: cp.options.criticType, repo: node.repo ?? null, repoKey: node.repoKey,
    branch: node.branch, worktree: node.worktree, baseRef: cp.baseRef, base: cp.base, head: cp.head, pr: cp.pr,
    reviewedBase: cp.reviewedHead ? cp.base : null, reviewedHead: cp.reviewedHead, owners: cp.owners,
    workerTasks: { implementer: node.id, critic: `${node.id}/gate-impl-r1` },
    workerLabels: { implementer: `implement:${node.id}`, critic: `critic:${node.id}:r1` },
    acceptance: cp.requiredAcceptance, reportedAcceptance: cp.acceptance, findings: cp.open,
    needsProof: cp.needsProof, receipt: cp.receipt, writerClaim: cp.writerClaim ?? null,
    maxRounds: cp.options.maxRounds, options: cp.options,
  },
})

const completedNode = (node, cp) => {
  const done = node.completion
  if (!checkpointOwners(cp) || !chainTargetMatches(node, done) || done.baseRef !== cp.baseRef || done.base !== cp.base
    || done.reviewedBase !== done.base || !sha(done.head) || done.reviewedHead !== done.head
    || done.open.length || !acceptanceMet(cp.requiredAcceptance, done.acceptance)
    || !Array.isArray(done.needsProof) || done.needsProof.length || (cp.options.commitOnly && nonblank(done.pr))) {
    return chainResult(node, cp, 'verify-completion')
  }
  if (node.checkpoint && (cp.stage !== 'converged' || done.head !== cp.head || nonblank(cp.pr) && done.pr !== cp.pr)) {
    return chainResult(node, cp, 'verify-completion')
  }
  const rounds = node.checkpoint ? cp.rounds : [{ round: 1, head: done.head, findings: [], withdrawn: [], accepted: [], triaged: true }]
  return chainResult(node, withDerivedPhase({ ...cp, head: done.head, reviewedHead: done.head, pr: done.pr ?? null, acceptance: done.acceptance, rounds }))
}
const continuedNode = (node) => {
  const saved = node.checkpoint
  const pair = chainOwners(node)
  if (saved.id !== node.id || saved.repoKey.toLowerCase() !== node.repoKey.toLowerCase()
    || !chainTargetMatches(node, saved) || saved.baseRef !== node.base || saved.base !== node.baseSha) {
    return chainResult(node, checkpoint(node), 'verify-checkpoint', 'checkpoint identity disagrees with the assigned node')
  }
  if (node.owners && (!pair || (saved.owners && !samePair(saved.owners, pair)))) {
    return chainResult(node, saved, 'verify-checkpoint', 'checkpoint belongs to a different worker pair')
  }
  const cp = { ...saved, owners: saved.owners ?? pair }
  if (node.completion) return completedNode(node, cp)
  const advanced = advanceCheckpoint(node, cp, node.transition)
  if (!advanced && matchesCriticReview(cp, node.transition) && duplicateFindingIds(node.transition.findings)) {
    return chainResult(node, cp, 'resume-pr-review', 'critic returned duplicate finding IDs')
  }
  return advanced ? chainResult(node, advanced) : chainResult(node, cp, 'verify-transition', 'transition does not match the checkpoint stage, target, head, pair or evidence')
}

const chainReview = (node, head, cp) => {
  const proof = cp.needsProof.length || cp.receipt
    ? `\nWriter-reported evidence, unverified: ${JSON.stringify({ needsProof: cp.needsProof, receipt: cp.receipt })}. Report what covers this exact head and these commands. Root verifies receipts before closing evidence; do not run builds.` : ''
  const target = { ...head, branch: node.branch, worktree: node.worktree }
  return `${reviewFor(node, node.baseSha, target, 1, cp.needsProof)}${proof}`
}

const deliverNode = async (node, take, resuming) => {
  if (node.checkpoint) return continuedNode(node)
  const cp = checkpoint(node)
  if (node.completion) return completedNode(node, cp)
  if (node.owners) return chainResult(node, cp, 'verify-checkpoint')
  if (resuming && !node.start) return chainResult(node, cp, 'verify-checkpoint', 'resumed wave needs a checkpoint or explicit start')
  if (!take()) return chainResult(node, cp)
  const id = node.id
  let head
  let run
  try {
    const binding = `\nBefore writing, confirm branch ${node.branch} in ${node.worktree}, repository ${node.repoKey}, from ${node.base} at ${node.baseSha}. If any coordinate disagrees, stop and report it. Report owed validation commands and any receipt for this head.`
    run = await implement(`${briefFor(node, node.base)}${binding}`,
      { label: `implement:${id}`, taskId: id, phase: 'Implement', schema: DONE, agentType: 'doctrine:implementer', model: node.model },
      node, () => take(1))
    head = run.head
  } catch (error) {
    return chainResult(node, cp, 'recover-implementer', `implementer error: ${error?.message || error}`)
  }
  // Name the last writer's label and the count only where a fresh agent took over.
  const counted = (result, critics = 0) => {
    if (run.writers === 1) return result
    result.handoff.workerLabels.implementer = run.label
    return { ...result, agents: { implementers: run.writers, critics } }
  }
  if (run.unfinished) {
    const stopped = counted(chainResult(node, cp, 'recover-implementer', `implementer work is unfinished after ${run.writers} agent(s)`))
    if (head?.handover) stopped.handoff.handover = head.handover
    return stopped
  }
  if (!headRecord(head) || !chainTargetMatches(node, head)) {
    return counted(chainResult(node, cp, 'recover-implementer', 'implementer returned no exact commit on the assigned branch and worktree'))
  }
  const written = writerState(cp, head)
  if (written.stage === 'publication' || !take()) return counted(chainResult(node, written))
  try {
    const audits = node.criticType === 'auditor'
    const verdict = await agent(chainReview(node, head, written),
      { label: `critic:${id}:r1`, taskId: `${id}/gate-impl-r1`, phase: 'Review', schema: FINDINGS,
        agentType: audits ? 'doctrine:auditor' : 'doctrine:critic', model: node.criticModel })
    if (findings(verdict?.findings)) return counted(chainResult(node, reviewedState(written, verdict.findings, [])), 1)
    if (findingShapes(verdict?.findings)) return counted(chainResult(node, written, 'resume-pr-review', 'critic returned duplicate finding IDs'), 1)
    return counted(chainResult(node, written), 1)
  } catch (error) {
    return counted(chainResult(node, written, 'resume-pr-review', `critic error: ${error?.message || error}`), 1)
  }
}

const runChain = async (specs, take, meter, resuming) => {
  const nodes = []
  let status = 'converged'
  for (const spec of specs) {
    if (status !== 'converged') {
      nodes.push({ id: spec.id, status: 'not-started', why: 'an earlier node of this chain did not converge' })
      continue
    }
    const before = meter ? meter() : 0
    const result = await deliverNode(chainNode(spec), take, resuming)
    if (meter) result.tokens = meter() - before
    status = result.status
    nodes.push(result)
    log(`${result.id}: ${result.status} after ${result.rounds.length} review round(s)`)
  }
  return { status, nodes }
}

const runChains = async (chains) => {
  let spent = 0
  // `reserve` keeps room for the node's critic when a fresh implementer is wanted.
  const take = (reserve = 0) => spent + reserve < BUDGET && ++spent > 0
  // Host token counts are run-wide, so they belong to one node only when one chain runs.
  const meter = chains.length === 1 && typeof budget !== 'undefined' && typeof budget?.spent === 'function' ? () => budget.spent() : null
  const resuming = chains.flat().some((node) => node.checkpoint || node.owners || node.completion)
  const settled = await parallel(chains.map((chain) => () => runChain(chain, take, meter, resuming)))
  const results = settled.map((result, index) => result || { status: 'failed',
    nodes: chains[index].map((node) => ({ id: node.id, status: 'failed', why: 'the chain stopped with an error' })) })
  const status = results.some((result) => result.status === 'decision needed') ? 'decision needed'
    : results.every((result) => result.status === 'converged') ? 'converged' : 'unconverged'
  return { ...empty, branch: null, worktree: null, status,
    pushed: results.some((chain) => chain.nodes.some((node) => node.pushed)), chains: results }
}


const criticTask = `${id}/gate-impl-r1`
const owners = a.owners
const sha = (value) => typeof value === 'string' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(value)
const validOwner = (value) => typeof value === 'string' && value.trim() !== ''
  && ![id, criticTask, `implement:${id}`, `critic:${id}:r1`].includes(value)
const bound = validOwner(owners?.implementer) && validOwner(owners?.critic) && owners.implementer !== owners.critic

const ownership = (head, action, findings = []) => {
  phase('Handoff')
  return {
    action, id, repo: a.repo || null, repoKey: a.repoKey || null, base,
    branch: head?.branch || a.branch || null, worktree: head?.worktree || a.worktree || null,
    head: head?.commit || null, pr: head?.pr || null,
    owners: bound ? owners : null,
    workerTasks: { implementer: id, critic: criticTask },
    workerLabels: { implementer: `implement:${id}`, critic: `critic:${id}:r1` },
    implementerBrief: action === 'bind-pr-pair' || action === 'resume-implementer'
      ? implementerBrief.replace('When the work is committed, push your feature branch only', 'When root authorizes publication, push your feature branch only')
      : null,
    reviewBrief: a.brief, acceptance: a.acceptance || [], reportedAcceptance: head?.acceptance || [], findings,
    options: { maxRounds: MAX, agentBudget: a.agentBudget ?? null, improve: a.improve ?? false, diffLines: a.diffLines ?? null,
      combined: Boolean(a.combined), diffKind: KIND, close: Boolean(a.close),
      model: MODEL, criticModel: CRITIC_MODEL },
    next: 'Record the actual host worker handles. Task IDs and labels are locators, not resume handles. Use the same pair for fixes and delta review. Resubmit the recorded owners or completion, without rerunning initial dispatch. If the host cannot resume a role, hold the PR until root can establish a safe recorded transfer.',
  }
}

const nodeReply = (result) => {
  if (!strictReplies || !a.deliveryReceipt) return result
  const { id, status, branch, worktree, commit, pr, acceptance, rounds, open, fixedUnreviewed, pushed, handoff } = result
  return {
    id, status, acceptance, rounds, open, fixedUnreviewed, pushed,
    ...(branch ? { branch } : {}), ...(worktree ? { worktree } : {}), ...(commit ? { commit } : {}),
    ...(pr ? { pr } : {}), ...(handoff ? { handoff } : {}),
  }
}
const empty = {
  id, status: 'failed', branch: a.branch || null, worktree: a.worktree || null,
  commit: null, pr: null, acceptance: [], rounds: [], open: [], fixedUnreviewed: false, pushed: false,
}
if (a.chains !== undefined) {
  const why = refusal()
  return why ? { ...empty, branch: null, worktree: null, why } : runChains(a.chains)
}
if (typeof a.brief !== 'string' || !a.brief.trim() || !a.branch) return nodeReply(empty)
// A one-shot workflow has no proof of resumable workers. A completed review is
// reusable only when root supplies its bound pair and matching current revision.
if (a.completion) {
  const done = a.completion
  const valid = bound && done.branch === a.branch && done.baseRef === base
    && typeof done.worktree === 'string' && done.worktree.trim() !== ''
    && (!a.worktree || a.worktree === done.worktree)
    && sha(done.head) && done.reviewedHead === done.head
    && sha(done.base) && done.reviewedBase === done.base
    && Array.isArray(done.open) && done.open.length === 0
    && Array.isArray(done.acceptance) && done.acceptance.length > 0
    && done.acceptance.every((check) => check?.pass === true)
    && (a.acceptance || []).every((check) => done.acceptance.some((result) => result.check === check))
  if (!valid) return nodeReply({ ...empty, status: 'handoff', handoff: ownership(null, 'verify-completion') })
  const missing = unnamed(Array.isArray(done.commits) ? done.commits : [])
  if (missing.length) return nodeReply({ ...empty, status: 'handoff', handoff: { ...ownership({ ...done, commit: done.head }, 'resume-implementer'), missing } })
  return nodeReply({
    ...empty, status: 'converged', worktree: done.worktree, commit: done.head, pr: done.pr || null,
    acceptance: done.acceptance, pushed: Boolean(done.pr), ...(UNIT.length ? { commits: done.commits } : {}),
    handoff: { ...ownership({ ...done, commit: done.head }, 'record-pr-pair'), reviewedBase: done.base, reviewedHead: done.head },
  })
}
if (a.owners) {
  return nodeReply({ ...empty, status: 'handoff', handoff: ownership(null, bound ? 'resume-implementer' : 'bind-pr-pair') })
}
if (a.handoffOnly || BUDGET < 2) {
  return nodeReply({ ...empty, status: 'handoff', handoff: ownership(null, 'bind-pr-pair') })
}

phase('Implement')
let writerAgents = 1
const survived = async (start) => {
  try { return await start() } catch (error) {
    if (!answered) throw error
    return { error: `implementer error after ${answered} agent(s): ${error?.message || error}` }
  }
}
const run = await survived(() => implement(
  implementerBrief,
  { label: `implement:${id}`, taskId: id, phase: 'Implement', schema: replySchema(DONE, 'Head'), agentType: 'doctrine:implementer', model: MODEL, ...(a.effort ? { effort: a.effort } : {}), ...(a.worktree || a.repo ? {} : { isolation: 'worktree' }) },
  { branch: a.branch, worktree: a.worktree },
  () => writerAgents + 2 <= BUDGET && ++writerAgents > 0
))
if (run.error) return nodeReply({ ...empty, why: run.error, agents: { implementers: answered, critics: 0 } })
const head = run.head
const unit = UNIT.length ? { commits: run.commits } : {}
// Agent counts are reported for a forest, and for any node that needed a fresh implementer.
const counted = (critics) => !strictReplies && (a !== input || run.writers > 1) ? { agents: { implementers: run.writers, critics } } : {}
const relabelled = (handoff) => run.writers > 1 ? { ...handoff, workerLabels: { ...handoff.workerLabels, implementer: run.label } } : handoff
if (COMMIT_ONLY && head) head.pr = null
if (BUILD_ONLY) {
  const built = !run.unfinished && Boolean(head?.commit && head.worktree && head.branch)
  return {
    ...empty, status: built ? 'built' : 'failed', branch: head?.branch || a.branch, worktree: head?.worktree || a.worktree || null,
    commit: head?.commit || null, acceptance: head?.acceptance || [], open: head?.handover?.open || [], summary: head?.summary || '',
    ...(head?.needsProof?.length ? { needsProof: head.needsProof } : {}), ...(head?.tests?.length ? { tests: head.tests } : {}), ...(head?.noTests ? { noTests: head.noTests } : {}), ...(head?.askedPaths?.length ? { askedPaths: head.askedPaths } : {}), ...(head?.remarks?.length ? { remarks: head.remarks } : {}), ...(built ? {} : { why: head && isBlocked(head) ? 'blocked' : 'unfinished' }),
    ...unit, ...(run.writers > 1 ? { agents: { implementers: run.writers, critics: 0 } } : {}),
  }
}
if (run.unfinished || !head?.commit || !head.worktree || !head.branch) {
  const partial = run.unfinished && head?.commit ? { status: 'unconverged', commit: head.commit, pr: head.pr || null, pushed: Boolean(head.pr), branch: head.branch, worktree: head.worktree } : {}
  return nodeReply({ ...empty, ...partial, ...unit, ...counted(0),
    handoff: { ...relabelled(ownership(partial.commit ? head : null, 'recover-implementer')), ...(head?.handover && run.unfinished ? { handover: head.handover } : {}), ...(run.unfinished && run.missing.length ? { missing: run.missing } : {}) } })
}
const needsProof = head.needsProof || []
const pending = needsProof.length ? { needsProof } : {}

const IMPROVE_ON = Boolean(a.improve)
const diffLines = Number.isInteger(a.diffLines) && a.diffLines >= 0 ? a.diffLines : null
let improveSkip = null
if (IMPROVE_ON && a.improve !== 'force') {
  if (KIND === 'mechanical') improveSkip = 'mechanical'
  else if (KIND === 'docs') improveSkip = 'docs-only'
  else if (KIND === 'implementation' && diffLines === null) improveSkip = 'needs-diffstat'
  else if (KIND === 'implementation' && diffLines < 150) improveSkip = 'under-150-lines'
}
const combinedOn = IMPROVE_ON && Boolean(a.combined) && !improveSkip

const round = 1
phase('Review')
let response
try {
  response = await agent(
    `${reviewFor({ ...a, id }, base, head, round, needsProof)}${combinedOn ? ASK_IMPROVE : ''}`,
    { label: `critic:${id}:r${round}`, taskId: criticTask, phase: 'Review', schema: replySchema(combinedOn ? FINDINGS_IMPROVE : FINDINGS, 'Findings'), agentType: 'doctrine:critic', model: CRITIC_MODEL }
  )
} catch {
  log('The critic call failed. Review can resume on the recorded head.')
}

const review = Array.isArray(response?.findings) ? response : null
const open = review?.findings || []
const rounds = review ? [{ round, raw: open.length, confirmed: [] }] : []
const accepted = acceptanceMet(a.acceptance, head.acceptance)
const cleanReview = Boolean(review) && !open.length && accepted
const action = !review ? 'resume-pr-review' : open.length ? 'triage-pr-findings'
  : !accepted ? 'verify-acceptance' : 'bind-reviewed-pair'
const improvement = !IMPROVE_ON ? {} : improveSkip ? { improvements: [], outOfScope: [], skipped: improveSkip }
  : !cleanReview ? { improvements: [], outOfScope: [], skipped: 'not-converged' }
  : combinedOn ? { improvements: topThree(review.improvements), outOfScope: uniq(review.outOfScope) }
  : { improvements: [], outOfScope: [], skipped: 'resume-same-critic' }
const close = a.close ? { ran: false, skipped: 'root-owned', pr: null, docs: [], noImpactReason: null, lessonCandidates: [] } : null

return nodeReply({
  ...empty,
  status: cleanReview ? 'handoff' : 'unconverged',
  branch: head.branch, worktree: head.worktree, commit: head.commit, pr: head.pr || null,
  acceptance: head.acceptance, rounds, open, pushed: Boolean(head.pr),
  ...pending,
  ...unit,
  ...counted(1),
  handoff: { ...relabelled(ownership(head, action, open)), ...pending, initialReview: review ? { head: head.commit, findingCount: open.length } : null },
  ...(close ? { close } : {}),
  ...improvement,
  ...(IMPROVE_ON && diffLines !== null ? { diffLines } : {}),
})

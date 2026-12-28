export const meta = {
  name: 'fix-round',
  description: 'Classify a CI failure or prepare a conflict fix for the PR’s existing implementer and critic',
  whenToUse: 'When a PR has failed checks on its current head or a merge conflict with its base.',
  phases: [
    { title: 'Classify', detail: 'a debugger classifies evidence for standalone work' },
    { title: 'Fix', detail: 'an implementer repairs a standalone branch or resolves a standalone conflict' },
    { title: 'Review', detail: 'an independent critic reviews the standalone fix delta' },
    { title: 'Handoff', detail: 'root resumes the recorded PR workers with the decisive delta' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: fix-round. PR mode is read-only. Explicit standalone mode may only commit in its assigned worktree.
 * Class: procedure. Nesting: none (no child workflows).
 * Tier 1 retains an upper bound of 3 agents; a standalone classification, implementation and review.
 *
 * args (object):
 *   repo            string     absolute path of the main checkout
 *   repoKey         string     optional stable owner/repository identifier for writer-cap enforcement
 *   worktree        string     optional absolute path of the PR's worktree (root assigns one if absent)
 *   branch          string     the PR head branch
 *   headBranch      string     optional forge-reported head branch to check against branch
 *   pr              string     optional PR number or URL (branch and repository also identify the assignment)
 *   kind            string     optional 'ci' (default) or 'conflict'
 *   check           { name, checkId?, os?, log?, logPath?, url? }  kind ci: the failing check with its log text, a saved log file or a run URL
 *   base            string     optional, kind conflict: the base ref to merge, e.g. "origin/main"
 *   head            string     the head commit the check failed on, or the PR head the conflict is against
 *   register        string     optional path of the project's flake register or failure-signature register
 *   standalone      boolean    optional enable standalone diagnosis and fix without a PR
 *   classification  { ... }     optional root diagnosis on the exact failed head
 *   known           boolean    optional: the signature matches a register entry, so the classifier runs at Economy
 *   securityBoundary boolean   optional: the fix touches a security boundary, so the critic runs at Frontier
 *   prior           [string]   optional earlier gate findings the fix must not reopen
 *   noBuilds        boolean    optional: the machine is CPU-bound; skip builds and heavy tests and rely on CI
 *   ceiling         string     optional capability ceiling: light (Economy), balanced (Specialist) or heavy (Frontier); clamps every stage's model
 *   tier            number     optional intensity 1-3 (default 2): critic rounds 1, 3 or 5 unless maxRounds is set
 *   maxRounds       number     optional fix and review rounds
 *   checks          [object]   optional, kind ci: every failing job of the head, each { name, os?, log?, logPath?, url? }; classified in one pass (instead of check)
 *   worktreeHead    string     optional: the PR worktree's current head; when it differs from head the failure is stale and no agent runs
 *   preflight       [string]   optional commands the implementer runs under a hardware lock lease before finishing, e.g. "cargo fmt --check"; a refused lease returns unverified
 *   slotAssignment  { ... } | [object]   optional: a rename the implementer applies and verifies by grep (slotLeftovers must be 0 or the round fails)
 *
 * returns {
 *   kind, class: 'flake' | 'infra' | 'real' | 'unknown' | null (conflict),
 *   status: 'handoff' | 'fixed' | 'unverified' | 'unconverged' | 'rerun-recommended' | 'failed' | 'skipped-stale',
 *   commit, head: (standalone fix revision or null for a handoff), worktree,
 *   rounds: [{ round, confirmed: [{ id, severity, title, location, fix }] }],
 *   open: [finding], rerun: [check name], registerEntry: (a proposed new flake entry, unwritten, or null),
 *   ciMustCover: pending checks after a standalone lease refusal,
 *   needsProof: optional commands a refused lease left unrun,
 *   pushed: false, handoff: (optional root action, PR/head identity and concise evidence),
 * }
 */

const a = args || {}
const KIND = a.kind === 'conflict' ? 'conflict' : 'ci'
const TIER = a.tier || 2
const standalone = a.standalone === true && !a.pr
const branchName = (value) => typeof value === 'string' ? value.trim().replace(/^refs\/heads\//, '') : ''
const branch = branchName(a.branch)
const reportedBranch = branchName(a.headBranch)
const headBranch = reportedBranch || branch
const MAX = a.maxRounds || (TIER >= 3 ? 5 : TIER <= 1 ? 1 : 3)
const checks = (Array.isArray(a.checks) && a.checks.length ? a.checks : [a.check]).map((job) => job || {})
const check = checks[0]
const PREFLIGHT = (Array.isArray(a.preflight) ? a.preflight : []).filter((c) => typeof c === 'string' && c.trim())
const slots = Array.isArray(a.slotAssignment) ? a.slotAssignment : a.slotAssignment ? [a.slotAssignment] : []
const SEV = ['critical', 'high', 'medium', 'low']
const unique = (items) => [...new Set(items.filter(Boolean))]
const CLASSES = ['real', 'flake', 'infra', 'unknown']

// Model per stage at the minimum capable tier (skills/dispatch/model-and-effort.md), clamped to the ceiling.
const MODELS = [TIERS.economy, TIERS.specialist, TIERS.frontier]
const CAP = { light: 0, economy: 0, balanced: 1, specialist: 1, heavy: 2, frontier: 2 }[String(a.ceiling || 'heavy').toLowerCase()] ?? 2
const pick = (want) => {
  const t = Math.min(want, CAP)
  return { model: MODELS[t], effort: t === 0 ? 'low' : t === 1 ? 'medium' : 'high' }
}
const CLASSIFY_AT = pick(a.known ? 0 : 1)

const QUICK = "Before each push, or before handing back a commit you may not push, run the repository's quick checks (format, docs, changelog, golden files, single-file lint: the cheap CI job's commands that need no build, seconds; a linter that compiles, such as clippy, is not one) and report them."
const HW = QUICK + ' ' + (a.noBuilds
  ? 'The machine is CPU-bound: run no builds or test suites; CI judges them.'
  : 'Do not run builds, test suites or compiling linters locally unless a CI-first checks exception applies (skill ci-and-hardware): the failing job log cannot explain the failure, the hosted CI is recorded as down, the repository is private, or the check needs hardware the hosted runners lack. For a CI failure, run only the focused reproduction. Local-model runs take a hardware lock lease (CPU, RAM, disk; GPU and VRAM for local models), queue on refusal and never bypass it.')
// Merge evidence (skill git-publication): the receipt an ordinary pull request into a release train needs.
const RUST_CACHE = ' Any independently authorized local Rust check must use the installed scripts/local-rust-cache.mjs gate (doctrine:ci-and-hardware, Local Rust CI cache), including nested Cargo. Leave unsupported routes unverified.'
const PROOF = a.noBuilds ? '' : ' Compile or run the narrowest test while a lease is free; if a lease is refused, commit and return "needs proof": the head, and in needsProof the commands to run. Merge evidence: if this change goes into a release train, is not security work and merge_evidence is local-proof (the plugin\'s scripts/local-proof.mjs setting, run in the repository), the local run it needs is allowed. For authorized local Rust checks, follow doctrine:ci-and-hardware (Local Rust CI cache) and classify the exact routes for the local-proof.mjs run invocation and use the independently approved file with --approved-plan. Write the acceptance checks before the code, see each new test fail against a broken version, then on the final committed head, under a hardware lock lease, run scripts/local-proof.mjs run --out <file outside the repository> --base <train> --affected "<part: why>" -- <program> <args> over the affected parts (edited, their dependents, readers of changed data). Report the receipt path, the affected list and how each new test was seen failing.'
const NOACT = 'Never push, rerun CI, merge, comment on the PR or write the flake register.'
const logOf = (c) => (c.log ? `Log excerpt:\n${String(c.log).slice(-12000)}` : c.logPath ? `Read the saved log at ${c.logPath} (tail and error matches first).` : c.url ? `Fetch the job log from ${c.url} (tail and error matches first).` : 'No log was given: classify unknown.')
const prior = (a.prior || []).length ? `\nEarlier gate findings the fix must not reopen:\n${a.prior.map((p) => `- ${typeof p === 'string' ? p : JSON.stringify(p)}`).join('\n')}` : ''
const where = a.worktree
  ? `Work in the existing worktree ${a.worktree} (PR branch ${a.branch || '(current)'}).`
  : a.repo
    ? `Create a worktree of ${a.repo} for the PR branch ${a.branch || '(name it from the PR)'} at ${a.head || 'its head'} under the Doctrine worktree rules and work only there.`
    : 'Work in your fresh worktree on the PR branch.'

const CLASS = {
  type: 'object',
  properties: {
    class: { type: 'string', enum: CLASSES },
    confidence: { type: 'string', enum: ['high', 'medium', 'low'] },
    cause: { type: 'string' },
    signature: { type: 'string' },
    excerpt: { type: 'string' },
    formatOnly: { type: 'boolean', description: 'true only when every failing line is a formatting or lint-style diff that a formatter or a mechanical edit fixes' },
  },
  required: ['class', 'confidence', 'cause', 'signature', 'excerpt'],
}
const VERDICT = {
  type: 'object',
  properties: { agree: { type: 'boolean' }, class: { type: 'string', enum: CLASSES }, reason: { type: 'string' } },
  required: ['agree', 'class', 'reason'],
}
const DONE = {
  type: 'object',
  properties: {
    worktree: { type: 'string' },
    branch: { type: 'string' },
    commit: { type: 'string' },
    summary: { type: 'string' },
    receipt: { type: 'string', description: 'path of the local-proof receipt, where merge evidence applies' },
    intent: { type: 'string' },
    needsProof: { type: 'array', items: { type: 'string' }, description: 'commands a refused lease left unrun, for root to queue' },
    leaseRefused: { type: 'boolean', description: 'true when a hardware lock lease for the preflight checks was refused' },
    notRun: { type: 'array', items: { type: 'string' }, description: 'preflight checks that were not run' },
    slotLeftovers: { type: 'integer', description: 'matches of the replaced slot string still in the worktree after the rename' },
  },
  required: ['worktree', 'branch', 'commit', 'summary'],
}
const FINDINGS = {
  type: 'object',
  properties: { findings: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, severity: { type: 'string', enum: SEV }, title: { type: 'string' }, location: { type: 'string' }, evidence: { type: 'string' }, fix: { type: 'string' } }, required: ['id', 'severity', 'title', 'location', 'evidence', 'fix'] } } },
  required: ['findings'],
}

const out = (o) => ({ kind: KIND, class: null, status: 'failed', commit: null, head: null, worktree: a.worktree || null, rounds: [], open: [], rerun: [], registerEntry: null, ciMustCover: [], pushed: false, ...o })

const handoff = (action, classification, evidence) => {
  phase('Handoff')
  return out({
    status: 'handoff',
    class: classification,
    handoff: {
      action,
      repo: a.repo || null,
      repoKey: a.repoKey || null,
      pr: a.pr || null,
      branch: a.branch || null,
      headBranch: headBranch || null,
      base: a.base || 'origin/main',
      head: a.head || null,
      worktree: a.worktree || null,
      checks: checks.map(({ name, checkId, os, log, logPath, url }) => ({
        name, checkId, os, logPath, url, excerpt: typeof log === 'string' ? log.slice(-2000) : null,
      })),
      evidence,
    },
  })
}

// A PR head that moved since the failure was recorded: the failure is stale, so no agent runs.
if (a.head && a.worktreeHead && a.head !== a.worktreeHead) {
  log(`fix-round: the PR head moved from ${a.head} to ${a.worktreeHead}; the failure is stale and no agent runs`)
  return out({ status: 'skipped-stale' })
}
const invalidSlot = slots.findIndex((slot) => !slot?.file || !slot.from || typeof slot.to !== 'string')
if (invalidSlot >= 0) {
  return out({ status: 'failed', open: [{ id: 'slot-args', severity: 'high', title: 'slotAssignment needs file and from', location: '', evidence: JSON.stringify(slots[invalidSlot]), fix: 'pass { name, file, from, to }' }] })
}

log(`fix-round ${KIND}${a.pr ? ` (PR ${a.pr})` : ''}: tier ${TIER}, up to ${MAX} round(s)${KIND === 'ci' ? ', CI evidence first' : ''}`)

// Train CI goes through triage even for a single job or an existing diagnosis.
if (KIND === 'ci' && !standalone) {
  if (!headBranch || (reportedBranch && branch && reportedBranch !== branch)) {
    return handoff('verify-pr-head', null, {
      next: 'Confirm the PR head branch and failed SHA before routing CI evidence.',
    })
  }
  if (/^release\/.+$/.test(headBranch)) {
    return handoff('triage-train-ci', null, {
      reportedClassification: a.classification?.head === a.head && a.head ? a.classification : null,
      next: 'Send every failing job on this release head to triage-ci, including a single failure. Route a verified result to the dedicated train-wide fixer.',
    })
  }
}

// Stage 1 (ci only): classify. Only a real failure goes on to a fix. Every failing job of the head is read in one pass.
const nameOf = (c) => `"${c.name || '(unnamed)'}"${c.checkId ? ` [${c.checkId}]` : ''}`
const CLASSIFY_HEAD = checks.length > 1
  ? `Classify the ${checks.length} failing CI checks ${checks.map(nameOf).join(', ')} together, from every log below`
  : `Classify the failing CI check ${nameOf(check)}${check.os ? ` on ${check.os}` : ''}`
const LOGS = checks.length > 1 ? checks.map((c) => `Log of ${nameOf(c)}:\n${logOf(c)}`).join('\n') : logOf(check)
let cls = null
let excerpt = ''
if (KIND === 'ci') {
  const missing = checks.filter((job) => !(typeof job.log === 'string' && job.log.trim()) && !job.logPath && !job.url)
  if (missing.length) {
    return handoff('collect-ci-evidence', 'unknown', {
      missing: missing.map((job) => job.name || '(unnamed)'),
      next: 'Collect the decisive error or log locator for each failing job on the exact head before assigning a fix.',
    })
  }
  if (a.classification) {
    const reported = a.classification
    const exactHead = typeof a.head === 'string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i.test(a.head)
    if ((!standalone && !exactHead) || !a.head || reported.head !== a.head || !CLASSES.includes(reported.class) || !reported.excerpt) {
      return handoff('classify-pr-ci', 'unknown', {
        reason: 'The supplied classification has no decisive excerpt or is for a different head.',
      })
    }
    cls = reported
  } else if (!standalone) {
    return handoff('classify-pr-ci', 'unknown', {
      next: 'Root classifies the complete evidence or asks the assigned implementer for diagnosis. Reuse the recorded critic when an independent check is required.',
    })
  } else {
    phase('Classify')
    cls = await agent(
      `${CLASSIFY_HEAD}${a.pr ? ` (PR ${a.pr})` : ''}${a.head ? `, failed on head ${a.head}` : ''}.${a.register ? ` Compare with the register at ${a.register} first; a signature that matches an entry is a flake.` : ''}
flake: passes on rerun or depends on timing, ordering or a shared resource; infra: runner, network, quota, toolchain download or cache trouble outside the code; real: the change or its base breaks the build or a test deterministically; unknown: the evidence does not decide. Give the cause, a short exact failure signature (the decisive error line) and the decisive log excerpt. Read-only: do not rerun jobs, push, comment, merge or edit files. ${a.noBuilds ? 'Do not run builds or tests; read logs and code.' : 'Only if the job log cannot explain the failure, reproduce with a cheap focused command.'}
${LOGS}`,
      { label: `classify:${check.name || 'check'}`, phase: 'Classify', schema: CLASS, agentType: 'doctrine:debugger', model: CLASSIFY_AT.model, effort: CLASSIFY_AT.effort }
    )
    if (!cls) { log('classifier failed'); return out({ status: 'failed', open: [{ id: 'classify', severity: 'high', title: 'the classifier agent failed', location: check.name || '', evidence: '', fix: 'classify the existing evidence before routing any fix' }] }) }
  }
  excerpt = cls.excerpt
  let klass = cls.class
  if (TIER >= 2 && (klass === 'flake' || klass === 'infra')) {
    if (!standalone) {
      return handoff('confirm-classification', klass, {
        classification: cls,
        next: 'Have the PR critic refute the classification on this head before recommending a rerun. A disputed classification remains unresolved.',
      })
    }
    const v = await agent(
      `Second opinion on a CI classification. Check "${check.name || ''}" was classified ${klass} (${cls.confidence}): ${cls.cause}. Excerpt: ${cls.excerpt}.
Try to refute it: could this be a deterministic failure the change introduced? Read-only: do not rerun jobs, push, comment, merge or edit files.
${LOGS}`,
      { label: `refute:${check.name || 'check'}`, phase: 'Classify', schema: VERDICT, agentType: 'doctrine:critic', model: pick(1).model, effort: pick(1).effort }
    )
    if (!v || !v.agree || v.class !== klass) {
      klass = 'unknown'
      cls = { ...cls, class: 'unknown', cause: `${cls.cause} | independent confirmation: ${v?.reason || 'missing'}` }
    }
  }
  if (klass === 'flake' || klass === 'infra') {
    return out({
      class: klass,
      status: 'rerun-recommended',
      rerun: checks.map((c) => c.name || ''),
      registerEntry: klass === 'flake' ? { signature: cls.signature, cause: cls.cause, check: check.name || '', os: check.os || null } : null,
    })
  }
  if (klass !== 'real') {
    return out({ class: 'unknown', status: 'failed', open: [{ id: 'unclassified', severity: 'medium', title: 'the failure could not be classified', location: check.name || '', evidence: cls.cause, fix: 'obtain decisive evidence or ask the PR implementer for a focused diagnosis before any fix' }] })
  }
}

const brief = KIND === 'ci'
  ? `Fix the failing CI ${checks.length > 1 ? 'checks' : 'check'} ${checks.length > 1 ? checks.map(nameOf).join(', ') : `"${check.name || ''}"`}${check.os && checks.length === 1 ? ` (${check.os})` : ''} at its cause, not its symptom.${a.head ? ` It failed on head ${a.head}.` : ''}
Cause found: ${cls.cause}
Decisive log excerpt:
${excerpt}
Add or keep a test that would have caught it. Do not skip, weaken or loosen any test and do not widen a tolerance; if an old expectation was truly wrong, say why in the commit message. Change nothing beyond the failure.`
  : `Resolve the merge conflict of the PR branch against ${a.base || 'origin/main'}${a.head ? ` (PR head ${a.head})` : ''}: merge the base into the branch, resolve every conflict, and record in the commit message what each side intended and why the resolution keeps both intents. Do not drop either side's behaviour silently. Change nothing beyond the conflict.`
// Preflight checks run under a lease when one can be had; a refused lease is reported, never waited on, and CI must cover them.
const PREFLIGHT_RULE = !a.noBuilds && PREFLIGHT.length
  ? `\nBefore you finish, run these preflight checks in the worktree. Before acquiring a Doctrine-managed lease, read the owner override file per guides/owner-overrides.md. If it sets builds_use_hardware_lock: false, skip the explicit lease for build commands only. Still honor any host-enforced lock or refusal. Otherwise use the normal lease. Checks: ${PREFLIGHT.map((c) => `\`${c}\``).join(', ')}. This round does not wait for a lease: if it is refused, do not run them, set leaseRefused to true and list each one you did not run in notRun.`
  : ''
const repoLine = a.repoKey ? `repo: ${a.repoKey}\n` : ''
const SLOT_RULE = slots.map((slot) =>
  `\nApply the slot assignment "${slot.name || 'slot'}": in ${slot.file}, change "${slot.from}" to "${slot.to}" and update its derived paths ${JSON.stringify(slot.derived || [])}. Then search the changed and derived files for "${slot.from}". Report the number of matches across all assigned slots as slotLeftovers (0 when none).`
).join('')
const SLOT_CHECK = slots.map((slot) =>
  `\nFor the slot assignment, search ${slot.file} and its affected paths for "${slot.from}"; any remaining match is a finding.`
).join('')
const TEXT_RULE = 'Pull request text and commit messages go on standard input (git commit -F -, --body-file -) or in a file named after the repository, pull request (the branch until a number exists) and task, never a common name: parallel leaves share a temp folder. After every pull request create or edit, read the body back (gh pr view --json title,body), check that it describes this pull request, and report a mismatch.'
const RULES = `${prior}${PREFLIGHT_RULE}${SLOT_RULE}\nFollow your Doctrine implementer profile. Commit at each working milestone; ${NOACT} ${HW}${RUST_CACHE}${PROOF} Report the commit SHA. Root pushes the reviewed SHA and CI judges it. ${TEXT_RULE}`

if (!standalone) {
  return handoff('resume-pr-fix', cls?.class || null, {
    classification: cls,
    securityBoundary: Boolean(a.securityBoundary),
    ceiling: a.ceiling || null,
    implementerBrief: `${repoLine}${brief}\n${where}${RULES}`,
    criticBrief: `Review only the fix diff since ${a.head || 'the failing head'} on the exact new SHA. Read-only; do not edit, commit or run builds. Check the cause, whether tests or controls were weakened, whether earlier findings reopened, and whether the fix stays in scope.${a.noBuilds ? '' : ' Where merge evidence applies to the new head, run the plugin\'s scripts/local-proof.mjs verify on the implementer\'s receipt for it, append --expect rust and --approved-plan <approved file> for Rust or --expect non-rust for independently verified non-Rust, check its affected list and the shown failures; a missing or rejected receipt is a finding, unless the implementer returned needs proof (then the proof is pending).'}${prior}${SLOT_CHECK} ${NOACT}`,
    preflight: a.noBuilds ? [] : PREFLIGHT,
    slotAssignment: a.slotAssignment || null,
    maxRounds: MAX,
    ...(KIND === 'ci' && a.pr ? {
      hostedValidation: {
        workflow: 'review-changes',
        failedHead: a.head || null,
        next: 'For a ready PR held solely by post-push hosted analysis, submit verified live PR and ownership records, the complete required check set, and the exact proposed fix using validationPush. The recorded critic may substitute matching preliminary clearance solely for pre-push final review and the named hosted checks stay pending. Keep other preflight and authority in force.',
      },
    } : {}),
    next: 'Resume the recorded PR implementer, then the same independent critic on the exact fix head. Verify the failed SHA still identifies the relevant change before writing. Root checks preflight and slot evidence. Use final review for an ordinary push or the matched preliminary clearance for the validation-only push. Await the exact-head required results and final review before acceptance.',
  })
}

const fixAt = pick(cls?.formatOnly === true ? 0 : 1)
const REVIEW_AT = pick(a.securityBoundary ? 2 : 1)
const rounds = []
let open = []
let converged = false
let head = null
let leaseRefused = false
let notRun = []
let needsProof = []
let slotFailed = false
for (let round = 1; round <= MAX; round++) {
  phase('Fix')
  const fixed = await agent(
    round === 1
      ? `${repoLine}${brief}\n${where}${RULES}\nReturn the absolute worktree path, the branch, the new head commit SHA, a summary${KIND === 'conflict' ? ' and the intent of each side as one text' : ''}.`
      : `${repoLine}The critic found problems in the fix commit ${head.commit} in the worktree ${head.worktree} on branch ${head.branch}. Fix each at its cause; do not weaken tests.\n${JSON.stringify(open, null, 1)}\nOriginal task: ${brief}${RULES}\nReturn the same worktree and branch, the new head SHA and a summary.`,
    { label: `fix:r${round}`, phase: 'Fix', schema: DONE, agentType: 'doctrine:implementer', model: fixAt.model, effort: fixAt.effort, taskId: `${a.branch || 'fix-round'}/fix-r${round}`, ...(a.worktree || a.repo ? {} : { isolation: 'worktree' }) }
  )
  if (!fixed) {
    log(`fix round ${round}: the implementer failed; stopping`)
    open = [...open, { id: `fix-failed-r${round}`, severity: 'high', title: 'the fix agent failed; the head is not fixed or not reviewed', location: head ? head.commit : '', evidence: 'no result from the implementer', fix: 'rerun fix-round or fix by hand' }]
    break
  }
  if (!fixed.commit || (a.branch && fixed.branch !== a.branch) || (a.worktree && fixed.worktree !== a.worktree)) {
    open = [{ id: 'fix-revision', severity: 'high', title: 'the fix did not report the assigned branch or worktree', location: fixed.worktree || '', evidence: fixed.commit || '', fix: 'inspect the assigned worktree before proceeding' }]
    break
  }
  head = fixed
  if (fixed.leaseRefused) leaseRefused = true
  notRun = unique([...notRun, ...(Array.isArray(fixed.notRun) ? fixed.notRun : [])])
  needsProof = unique([...needsProof, ...(fixed.needsProof || [])])
  if (slots.length && fixed.slotLeftovers !== 0) {
    log(`fix round ${round}: a slot value is left or was not checked`)
    open = [{ id: `slot-leftover-r${round}`, severity: 'high', title: `an old slot string is left or was not reported`, location: slots.map((slot) => slot.file).join(", "), evidence: `slotLeftovers: ${fixed.slotLeftovers === undefined ? 'missing' : fixed.slotLeftovers}`, fix: 'apply the slot assignment at every place it names' }]
    slotFailed = true
    break
  }
  phase('Review')
  const review = await agent(
    `CI fix round ${round}: review ONLY the fix diff (the commits since ${a.head || 'the failing head'}) on branch ${head.branch} (head ${head.commit}) in ${head.worktree}. Read-only: do not edit, commit, push or merge; no builds.
Task the fix answers: ${brief}${KIND === 'conflict' ? `\nThe implementer recorded: ${head.intent || head.summary}` : ''}
Check:
1. The fix addresses the cause the log shows, not only the symptom.
2. No test is skipped, weakened or loosened, no tolerance widened and no check turned off, unless the commit explains why the old expectation was wrong; otherwise that is an acceptance-changing finding. A security control relaxed to pass is a finding for root, never accepted.
3. The fix does not reopen the earlier findings and does not change behaviour beyond the failure.${prior}${SLOT_CHECK}${a.noBuilds ? '' : needsProof.length ? `\nMerge evidence is pending: a lease was refused and root will run ${needsProof.map((c) => `\`${c}\``).join(', ')}. A missing receipt, or a new test not yet seen failing, is not by itself a finding.` : `\nMerge evidence: where it applies (release train, not security work, merge_evidence local-proof), the implementer's receipt is ${head.receipt || 'not reported'}. Confirm the change is ordinary (doubt means security), run the plugin's scripts/local-proof.mjs verify <receipt> --head ${head.commit}, append --expect rust and --approved-plan <approved file> for Rust or --expect non-rust for independently verified non-Rust, check its affected list for missed dependents and readers of changed data, and that each new test was seen failing; a missing or rejected receipt is a finding.`}
Return the findings (empty when none) and no improvements: this is a CI fix round, not an improvement pass.`,
    { label: `critic:r${round}`, phase: 'Review', schema: FINDINGS, agentType: 'doctrine:critic', model: REVIEW_AT.model, effort: REVIEW_AT.effort }
  )
  if (!review) {
    log(`critic round ${round} failed; stopping unconverged`)
    open = [{ id: `review-failed-r${round}`, severity: 'high', title: 'review failed: the fix commit was not reviewed', location: head.commit, evidence: 'no result from the critic', fix: 'rerun the review before pushing' }]
    break
  }
  open = review.findings
  rounds.push({ round, confirmed: open.map(({ id, severity, title, location, fix }) => ({ id, severity, title, location, fix })) })
  if (!open.length) { converged = true; break }
}

if (!head) return out({ class: cls ? cls.class : null, status: 'failed', open })
const pending = leaseRefused || needsProof.length > 0
const coverList = unique([...checks.map((c) => c.name), ...PREFLIGHT, ...notRun, ...needsProof])
const status = slotFailed ? 'failed' : !converged ? 'unconverged' : pending ? 'unverified' : 'fixed'
return out({
  class: cls ? cls.class : null,
  status,
  commit: head.commit,
  head: head.commit,
  worktree: head.worktree,
  rounds,
  open,
  ...(needsProof.length ? { needsProof } : {}),
  ciMustCover: pending ? (coverList.length ? coverList : ['every required check on the PR head']) : [],
})

export const meta = {
  name: 'review-changes',
  description: 'Doctrine critic gate on a diff range: pick review dimensions, find per dimension, dedupe, adversarially verify with two lenses, report a verdict',
  whenToUse: 'Before merging or closing a change: gate one branch or commit range with independent critics instead of a single review.',
  phases: [
    { title: 'Scope', detail: 'one explorer maps the diff and picks the dimensions' },
    { title: 'Find', detail: 'one critic per dimension; an auditor for the security dimension' },
    { title: 'Verify', detail: 'dedupe, then two refuting lenses per batch; arbiter on disagreement' },
    { title: 'Report', detail: 'verdict: no findings, or confirmed findings by severity' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

// doctrine:reply-schemas:begin
const STRICT_REPLIES = {
  Scope: {"type":"object","properties":{"analyzerEvidence":{"type":"object","properties":{"checks":{"type":"array","items":{"type":"object","properties":{"analyzer":{"type":"string"},"evidence":{"type":"string"},"head":{"type":"string"},"scope":{"type":"string"},"status":{"type":"string","enum":["complete","pending","unavailable"]}},"required":["analyzer","evidence","head","scope","status"],"additionalProperties":false}},"noApplicable":{"type":"string"}},"required":["checks","noApplicable"],"additionalProperties":false},"dimensions":{"type":"array","items":{"type":"object","properties":{"focus":{"type":"string"},"name":{"type":"string"}},"required":["focus","name"],"additionalProperties":false}},"files":{"type":"integer"},"reviewedRange":{"type":"string"},"securityBoundary":{"type":"boolean"},"summary":{"type":"string"}},"required":["dimensions","files","securityBoundary","summary"],"additionalProperties":false},
  Findings: {"type":"object","properties":{"analyzerEvidence":{"type":"object","properties":{"checks":{"type":"array","items":{"type":"object","properties":{"analyzer":{"type":"string"},"evidence":{"type":"string"},"head":{"type":"string"},"scope":{"type":"string"},"status":{"type":"string","enum":["complete","pending","unavailable"]}},"required":["analyzer","evidence","head","scope","status"],"additionalProperties":false}},"noApplicable":{"type":"string"}},"required":["checks","noApplicable"],"additionalProperties":false},"findings":{"type":"array","items":{"type":"object","properties":{"evidence":{"type":"string"},"fix":{"type":"string"},"id":{"type":"string"},"location":{"type":"string"},"severity":{"type":"string","enum":["critical","high","medium","low"]},"title":{"type":"string"}},"required":["evidence","fix","id","location","severity","title"],"additionalProperties":false}},"reviewedRange":{"type":"string"}},"required":["findings"],"additionalProperties":false},
  Votes: {"type":"object","properties":{"verdicts":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"real":{"type":"boolean"},"reason":{"type":"string"},"severity":{"type":"string","enum":["critical","high","medium","low"]}},"required":["id","real","reason","severity"],"additionalProperties":false}}},"required":["verdicts"],"additionalProperties":false},
}
// doctrine:reply-schemas:end
const strictReplies = args?.replyFormat === 'ratio-strict-v1'
const replySchema = (legacy, report) => strictReplies ? STRICT_REPLIES[report] : legacy

/*
 * Imperium Doctrine built-in workflow: review-changes. Read-only; never edits, pushes or merges.
 * Class: procedure (the implementation gate). Nesting: none (no child workflows).
 *
 * args (object; a string is read as the range in the current checkout):
 *   repo        string     absolute checkout path (default: the session's working directory)
 *   range       string     two-endpoint Git revision range, e.g. "origin/main...HEAD" (default)
 *   pr          string     optional PR number or URL; routes to root’s recorded critic without dispatching
 *   base        string     optional exact PR base SHA, required for a PR handoff
 *   head        string     optional exact PR head SHA, required for a PR handoff
 *   currentHead string     optional fresh remote head SHA; mandatory for a validationPush handoff
 *   validationPush {}      ready-PR CI fix only: verified ownership and live PR records, worktreeHead, solePrerequisite, the complete checks, and optional preliminary clearance with its own ownership snapshot
 *   brief       string     optional: what the change is meant to do (the acceptance the critics judge against)
 *   dimensions  [string]   optional: override the scout's dimensions
 *   batch       number     optional: findings per verifier batch (default 12)
 *   tier        number     optional intensity 1-3 (default 2): tier 1 is 2 agents (one all-dimension critic, one
 *                          verifier, no scout); tier 3 adds a third verify lens and the majority decides
 *   gate        string     optional: "implementation" (default) or "plan"; smallDiff applies to the implementation gate only
 *   diffKind    string     optional: "implementation" (default), "mechanical", "docs" or "policy" (policy text carries behavioural rules); sets the improvement-pass skip rule
 *   improve     boolean | string  optional (true, false or "force"): after convergence (verdict no-findings) one critic returns at most 3 ranked in-scope improvements and a separate out-of-scope list; skipped for mechanical edits, docs-only diffs and implementation diffs under 150 changed lines, unless "force"; at tier 1 it needs agentBudget of at least 4
 *   combined    boolean    optional, needs improve: the find critics return improvements in the same call; kept only when the gate converges, else discarded
 *   smallDiff   boolean    optional: an explorer counts insertions plus deletions from git diff --shortstat against the range; at most 60 lines, boundaryTouched false and checksGreen true returns gate "self-check" and runs no critic
 *   boundaryTouched boolean  optional; unset counts as touched
 *   checksGreen boolean  optional; unset counts as not green
 *   agentBudget number    optional; a tier 1 improvement pass needs at least 4
 *
 * returns {
 *   range, dimensions: [string], securityBoundary: boolean,
 *   verdict: 'no-findings' | 'findings' | 'incomplete' (a dimension or verify batch failed: re-run before trusting it) | 'self-check' (smallDiff only: root self-check, not critic-reviewed),
 *   findings: [{ id, dimension, severity, title, location, evidence, fix, verify }],
 *   rejected: number, coverage: { files: number, failedDimensions: [string], unverifiedBatches: number },
 *   handoff: review evidence and next action when pr is set,
 *   analyzerEvidence: { checks: [{ analyzer, scope, head, status, evidence }], noApplicable } (reported analyzer provenance and gaps),
 *   error: string (a prerequisite or scope blocked the review),
 *   gate: 'critic' | 'self-check' (set only with smallDiff), mergeGate: boolean (set only on the self-check path, always false), note: string (self-check path only),
 *   diffLines: number or null (set when the diff was counted),
 *   improvements: [{ rank, title, benefit, cost, risk, change, location }], outOfScope: [string], skipped: string (set only with improve: why the pass did not run),
 * }
 */

// Model per stage at the minimum capable tier (Doctrine minimum-capable rule): ECON (haiku) for explorers and source
// sweeps, SPEC (sonnet) for critics, debuggers, researchers, architects and innovators, FRONT (opus) only for a security
// auditor on a boundary.
const ECON = { model: TIERS.economy, effort: 'low' }
const SPEC = { model: TIERS.specialist, effort: 'medium' }
const FRONT = { model: TIERS.frontier, effort: 'high' }
const stageOf = (name) => (/secur/i.test(name) ? FRONT : SPEC)

const input = typeof args === 'string' ? { range: args } : (args || {})
const where = input.repo ? `the checkout at ${input.repo}` : 'the current checkout'
const range = input.range || (input.pr !== undefined ? `${input.base || ''}...${input.head || ''}` : 'origin/main...HEAD')
const sha = (value) => typeof value === 'string' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(value)
const ANALYZER_RULE = 'Before evaluation, use read-only Git to resolve both requested range endpoints independently of analyzer results. Report reviewedRange as both full commit IDs with the original separator, and use that immutable range throughout. Identify applicable analyzers for the changed scope. Reuse same-head results or run available analyzers only within existing read-only and CI-first authority. Builds, full suites, installs and unauthorized local compilation remain outside this review. For each applicable analyzer report its name, scope, reviewed head, evidence locator or blocker, and status: complete for observed results, pending for an eligible run that must still finish, unavailable when no approved execution path exists. If none applies, give a reason in noApplicable and leave checks empty. Stop evaluation for pending checks. Unavailable checks remain explicit coverage gaps while independent review continues.'
const textPresent = (value) => typeof value === 'string' && Boolean(value.trim())
const fixIdentity = ['repository', 'pr', 'branch', 'assignment', 'critic', 'failedHead', 'proposedHead']
const validCheckSet = (checks) => Array.isArray(checks) && checks.length > 0
  && checks.every(textPresent) && new Set(checks).size === checks.length
const sameCheckSet = (left, right) => validCheckSet(left) && validCheckSet(right)
  && left.length === right.length && left.every((name) => right.includes(name))
const sameAssignment = (left, right) => fixIdentity.every((key) => left?.[key] === right[key])
  && sameCheckSet(left?.requiredChecks, right.requiredChecks) && sameCheckSet(left?.hostedAfterPush, right.hostedAfterPush)

const validationHandoff = (pr) => {
  const request = pr.validationPush
  const ownership = request?.ownership
  const live = request?.live
  if (!fixIdentity.every((key) => textPresent(ownership?.[key])) || !textPresent(request?.ownershipEvidence)
    || ownership.pr !== pr.pr || ownership.failedHead !== pr.base || ownership.proposedHead !== pr.head) {
    return { error: 'The proposed fix does not match the verified PR ownership and fix assignment.' }
  }
  if (live?.ready !== true || !textPresent(live.evidence) || live.repository !== ownership.repository
    || live.pr !== ownership.pr || live.branch !== ownership.branch || live.head !== pr.currentHead
    || request.worktreeHead !== pr.head || ![pr.base, pr.head].includes(pr.currentHead) || pr.base === pr.head) {
    return { error: 'The live ready PR, branch or proposed commit changed; restart preliminary review on the exact fix revision.' }
  }
  const checks = request.checks
  if (!Array.isArray(checks) || !checks.every((check) =>
    textPresent(check?.name) && textPresent(check.evidence) && ['missing', 'pending', 'failed', 'passed'].includes(check.status))
    || !sameCheckSet(checks.map((check) => check.name), ownership.requiredChecks)
    || !validCheckSet(ownership.hostedAfterPush) || !ownership.hostedAfterPush.every((name) => ownership.requiredChecks.includes(name))) {
    return { error: 'The check reports do not match the complete required set in the verified fix assignment.' }
  }
  const preliminary = request.preliminary
  if (checks.some((check) => check.head !== pr.head)) {
    return { error: 'Hosted check evidence is stale for this proposed head.' }
  }
  if (preliminary && !sameAssignment(preliminary.ownership, ownership)) {
    return { error: 'Preliminary clearance does not match the recorded critic, PR, branch, fix assignment, revisions or required checks.' }
  }
  if (preliminary && (preliminary.clear !== true || !textPresent(preliminary.evidence))) {
    return { error: 'The recorded critic has not cleared this exact revision for a validation-only push.' }
  }
  if (checks.some((check) => check.status === 'failed')) return { error: 'A required hosted analyzer failed on the proposed head.' }
  if (checks.every((check) => check.status === 'passed') && pr.currentHead === pr.head) {
    if (!preliminary) return { error: 'The validation push clearance for this published fix is missing.' }
    return { action: 'resume-pr-review', checks, preliminary, next: 'Resume the recorded critic for final review using the green hosted analyzer evidence on this exact published head.' }
  }
  if (pr.currentHead === pr.head || checks.some((check) => check.status === 'pending')) {
    return { error: 'Required hosted analyzer results are still missing or pending on the proposed head.' }
  }
  const missing = checks.filter((check) => check.status === 'missing')
  if (request.solePrerequisite !== true || !missing.length || missing.some((check) => !ownership.hostedAfterPush.includes(check.name))) {
    return { error: 'A validation push requires every other required check to pass. Only the recorded post-push hosted checks may be missing.' }
  }
  if (!preliminary) {
    return { action: 'preliminary-pr-review', checks, next: 'Have the recorded critic inspect the exact fix diff, then record clearance against the verified PR, branch, both commits, assignment and complete required check set.' }
  }
  return {
    action: 'validation-push', checks, preliminary,
    next: 'The already-authorized publisher must recheck live ready PR identity, branch and failed published head against the ownership record and same-head preliminary clearance immediately before pushing. For this one validation-only push, use that clearance in place of pre-push final review and leave only the named hosted checks pending. Keep all other publication preflight, host and branch protections. Push only this exact head and hold final acceptance, readiness changes and merge for green required evidence and final critic review.',
  }
}

if (input.validationPush !== undefined && input.pr === undefined) {
  return { range, verdict: 'incomplete', findings: [], error: 'Validation push handoff requires an existing ready PR.' }
}
if (input.pr !== undefined) {
  const invalid = !input.pr || !sha(input.base) || !sha(input.head) || input.base.length !== input.head.length
    || range !== `${input.base}...${input.head}`
    || (input.validationPush === undefined && input.currentHead !== undefined && input.currentHead !== input.head)
  if (invalid) {
    return { range, verdict: 'incomplete', findings: [],
      error: 'PR review requires a matching range between exact base and head SHAs and a current head that has not moved.' }
  }
  const validation = input.validationPush === undefined ? null : validationHandoff(input)
  if (validation?.error) return { range, verdict: 'incomplete', findings: [], error: validation.error }
  return {
    range,
    verdict: 'incomplete',
    findings: [],
    handoff: {
      action: validation?.action ?? 'resume-pr-review',
      pr: input.pr,
      repo: input.repo || null,
      base: input.base,
      head: input.head,
      range,
      brief: input.brief || '',
      dimensions: input.dimensions || [],
      improve: input.improve ?? false,
      combined: Boolean(input.combined),
      diffKind: input.diffKind || 'implementation',
      ...(validation ? { publishedHead: input.currentHead, ownership: input.validationPush.ownership, ownershipEvidence: input.validationPush.ownershipEvidence, live: input.validationPush.live, checks: validation.checks, ...(validation.preliminary ? { preliminary: validation.preliminary } : {}) } : {}),
      next: validation?.next ?? `Confirm both PR revisions are current. ${ANALYZER_RULE} Then have the recorded independent critic review the supplied range. Root refutes or accepts findings and records the review against the exact SHA.`,
    },
  }
}
const TIER = input.tier || 2
const BATCH = input.batch || 12
const RULES = 'Read-only: do not edit files, commit, push or merge. Do not run builds or full test suites; read the diff and the code around it. Check evidence quality and validation support. Verify demonstrated failure for each new check and report missing proof. Every finding needs path:line, evidence, impact and the smallest fix. No style nitpicks.'
const SEV = ['critical', 'high', 'medium', 'low']

const ANALYZER_EVIDENCE = {
  type: 'object',
  properties: {
    checks: { type: 'array', items: {
      type: 'object',
      properties: {
        analyzer: { type: 'string' }, scope: { type: 'string' }, head: { type: 'string' },
        status: { type: 'string', enum: ['complete', 'pending', 'unavailable'] }, evidence: { type: 'string' },
      },
      required: ['analyzer', 'scope', 'head', 'status', 'evidence'],
    } },
    noApplicable: { type: 'string' },
  },
  required: ['checks', 'noApplicable'],
}
const withAnalyzerEvidence = (schema) => ({
  ...schema,
  properties: { ...schema.properties, reviewedRange: { type: 'string' }, analyzerEvidence: ANALYZER_EVIDENCE },
  required: [...schema.required, 'reviewedRange', 'analyzerEvidence'],
})
const boundary = (candidate) => typeof candidate === 'string' ? /^(.+?)(\.{2,3})(.+)$/.exec(candidate) : null
const sameRef = (requested, resolved) => !sha(requested) || requested.toLowerCase() === resolved.toLowerCase()
const reviewEvidence = (reply) => {
  const requested = boundary(range)
  const resolved = boundary(reply?.reviewedRange)
  if (!requested || !resolved || !sha(resolved[1]) || !sha(resolved[3]) || resolved[1].length !== resolved[3].length
    || requested[2] !== resolved[2] || !sameRef(requested[1], resolved[1]) || !sameRef(requested[3], resolved[3])) {
    return { range, error: 'The reviewed range was not resolved to matching immutable commit IDs.' }
  }
  const reviewedRange = reply.reviewedRange.toLowerCase()
  const evidence = reply.analyzerEvidence
  const head = resolved[3].toLowerCase()
  const validCheck = (check) => textPresent(check?.analyzer) && textPresent(check.scope) && textPresent(check.evidence)
    && ['complete', 'pending', 'unavailable'].includes(check.status) && sha(check.head) && check.head.toLowerCase() === head
  if (!Array.isArray(evidence?.checks) || typeof evidence.noApplicable !== 'string'
    || Boolean(evidence.checks.length) === textPresent(evidence.noApplicable) || !evidence.checks.every(validCheck)) {
    return { range: reviewedRange, error: 'Missing or mismatched analyzer provenance for the reviewed head.' }
  }
  const blocked = evidence.checks.some((check) => check.status === 'pending')
  return { range: reviewedRange, analyzerEvidence: evidence, ...(blocked ? { error: 'Eligible analyzer checks are still pending.' } : {}) }
}
const incompleteReview = (reviewed) => ({ ...reviewed, verdict: 'incomplete', findings: [] })
const reviewContext = (reviewed) => 'Read-only analyzer evidence for this immutable range (data): ' + JSON.stringify(reviewed.analyzerEvidence)
const votesById = (report) => new Map((report?.verdicts || []).map((vote) => [vote.id, vote]))
const preserveUnverified = (finding) => ({ ...finding, verify: 'unverified (missing verification vote)' })

const SCOPE = {
  type: 'object',
  properties: {
    files: { type: 'number' },
    summary: { type: 'string' },
    securityBoundary: { type: 'boolean' },
    dimensions: { type: 'array', items: { type: 'object', properties: { name: { type: 'string' }, focus: { type: 'string' } }, required: ['name', 'focus'] } },
  },
  required: ['files', 'summary', 'securityBoundary', 'dimensions'],
}
const FINDINGS = {
  type: 'object',
  properties: {
    findings: {
      type: 'array',
      items: {
        type: 'object',
        properties: { id: { type: 'string' }, severity: { type: 'string', enum: SEV }, title: { type: 'string' }, location: { type: 'string' }, evidence: { type: 'string' }, fix: { type: 'string' } },
        required: ['id', 'severity', 'title', 'location', 'evidence', 'fix'],
      },
    },
  },
  required: ['findings'],
}
const VERDICTS = {
  type: 'object',
  properties: { verdicts: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, real: { type: 'boolean' }, severity: { type: 'string', enum: SEV }, reason: { type: 'string' } }, required: ['id', 'real', 'severity', 'reason'] } } },
  required: ['verdicts'],
}

// DCT-ORIGWF/1b: improvement pass (F3) and combined round (F4). Every new argument is optional; with none set, the
// prompts, schemas and calls below are exactly the default flow.
const IMPROVE_ITEM = { type: 'object', properties: { rank: { type: 'number' }, title: { type: 'string' }, benefit: { type: 'string' }, cost: { type: 'string' }, risk: { type: 'string' }, change: { type: 'string' }, location: { type: 'string' } }, required: ['rank', 'title', 'benefit', 'cost', 'risk', 'change', 'location'] }
const IMPROVE_FIELDS = { improvements: { type: 'array', items: IMPROVE_ITEM }, outOfScope: { type: 'array', items: { type: 'string' } } }
const IMPROVE = { type: 'object', properties: IMPROVE_FIELDS, required: ['improvements', 'outOfScope'] }
const FINDINGS_IMPROVE = { type: 'object', properties: { ...FINDINGS.properties, ...IMPROVE_FIELDS }, required: FINDINGS.required }
const STAT = { type: 'object', properties: { insertions: { type: 'number' }, deletions: { type: 'number' } }, required: ['insertions', 'deletions'] }
const ASK_IMPROVE = ' Also return at most 3 ranked in-scope improvements (rank 1 is best; benefit, cost, risk, the smallest change and a location), and list ideas outside this change in outOfScope. Improvements never replace findings.'
const GATE = input.gate === 'plan' ? 'plan' : 'implementation'
const KIND = ['mechanical', 'docs', 'policy'].includes(input.diffKind) ? input.diffKind : 'implementation'
const wantsImprove = Boolean(input.improve)
const wantsSmall = Boolean(input.smallDiff) && GATE === 'implementation'
if (strictReplies && (wantsSmall || wantsImprove)) throw new Error('ratio-strict-v1 does not cover small-diff or improvement review')
const topThree = (list) => [...(list || [])].sort((x, y) => x.rank - y.rank).slice(0, 3)
const uniq = (list) => [...new Set(list || [])]

// The changed-line count comes from one Economy explorer, because a script has no shell. It is counted at most once,
// so smallDiff and the improvement pass share it.
let lines
let counted = false
const countLines = async () => {
  if (!counted) {
    counted = true
    const stat = await agent(
      `Read-only. In ${where}, run git diff --shortstat ${range} and return the number of insertions and the number of deletions as whole numbers (0 when a count is absent). Do not edit, commit or push.`,
      { label: 'diffstat', phase: 'Scope', schema: STAT, model: ECON.model, effort: ECON.effort, agentType: 'doctrine:explorer' }
    )
    lines = typeof stat?.insertions === 'number' && typeof stat?.deletions === 'number' ? stat.insertions + stat.deletions : undefined
  }
  return lines
}

// Why the improvement pass does not run, or null when it runs. An unknown line count does not skip it.
const improveSkip = async () => {
  if (!wantsImprove) return null
  if (TIER <= 1 && !(input.agentBudget >= 4)) return 'tier-1-budget'
  if (input.improve !== 'force') {
    if (KIND === 'mechanical') return 'mechanical'
    if (KIND === 'docs') return 'docs-only'
    if (KIND === 'implementation') {
      const n = await countLines()
      if (n !== undefined && n < 150) return 'under-150-lines'
    }
  }
  return null
}
const skip = await improveSkip()
const combinedOn = wantsImprove && Boolean(input.combined) && !skip

// smallDiff (F1, F2): the implementation gate is a root self-check when every condition holds; a critic never runs then.
if (wantsSmall) {
  const n = await countLines()
  if (n !== undefined && n <= 60 && input.boundaryTouched === false && input.checksGreen === true) {
    return { range, dimensions: [], securityBoundary: null, verdict: 'self-check', gate: 'self-check', mergeGate: false, diffLines: n, findings: [], rejected: 0, coverage: { files: null, failedDimensions: [], unverifiedBatches: 0 }, note: 'Root self-check in place of the critic: not critic-reviewed, and not a passed gate for the default merge.' }
  }
}

// Keys are added only when an argument asks for them. Improvements run after convergence; a combined round keeps its own.
const extras = async (verdict, pool, reviewed) => {
  const out = {}
  if (wantsSmall) out.gate = 'critic'
  if (counted) out.diffLines = lines ?? null
  if (!wantsImprove) return out
  if (skip) return { ...out, improvements: [], outOfScope: [], skipped: skip }
  if (verdict !== 'no-findings') return { ...out, improvements: [], outOfScope: [], skipped: 'not-converged' }
  if (combinedOn) return { ...out, improvements: topThree(pool.improvements), outOfScope: uniq(pool.outOfScope) }
  const r = await agent(
    `Improvement pass on ${reviewed.range} in ${where} (read-only). ${reviewContext(reviewed)} The critic gate confirmed no defect, so this round only proposes: return at most 3 ranked in-scope improvements (rank 1 is best; benefit, cost, risk, the smallest change and a location path:line) and list ideas outside this change in outOfScope. Never restate a finding that was already fixed. ${RULES}${input.brief ? ` Intended behaviour: ${input.brief}` : ''}`,
    { label: 'improve', phase: 'Report', schema: IMPROVE, model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
  )
  return r ? { ...out, improvements: topThree(r.improvements), outOfScope: r.outOfScope || [] } : { ...out, improvements: [], outOfScope: [], skipped: 'improve-failed' }
}

// Tier 1 ("cook"): 2 agents in total. One critic covers every dimension (no scout), one verifier refutes its findings.
if (TIER <= 1) {
  log('tier 1: 1 critic over all dimensions + 1 verifier (no scout, no arbiter)')
  phase('Find')
  const one = await agent(
    `Critic gate on ${range} in ${where}${input.brief ? `. Intended behaviour: ${input.brief}` : ''}. Cover correctness, security, tests and docs alignment in one pass and find defects that could change acceptance. ${RULES} ${ANALYZER_RULE} Prefix ids with D1-.${combinedOn ? ASK_IMPROVE : ''}`,
    { label: 'find:all', phase: 'Find', schema: replySchema(withAnalyzerEvidence(combinedOn ? FINDINGS_IMPROVE : FINDINGS), 'Findings'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
  )
  if (!one) return { range, dimensions: ['all'], securityBoundary: null, verdict: 'incomplete', findings: [], rejected: 0, coverage: { files: null, failedDimensions: ['all'], unverifiedBatches: 0 } }
  const reviewed = reviewEvidence(one)
  if (reviewed.error) return incompleteReview(reviewed)
  phase('Verify')
  const v = one.findings.length ? await agent(
    `Independent verifier for the critic gate on ${reviewed.range} in ${where} (read-only). ${reviewContext(reviewed)} For EACH finding, open the code and try to REFUTE it; default real=false when the evidence does not hold. Give a corrected severity.
${JSON.stringify(one.findings, null, 1)}`,
    { label: 'verify', phase: 'Verify', schema: replySchema(VERDICTS, 'Votes'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
  ) : null
  const vm = votesById(v)
  phase('Report')
  const findings = one.findings.flatMap((finding) => {
    const vote = vm.get(finding.id)
    const candidate = { ...finding, dimension: 'all' }
    if (!vote) return [preserveUnverified(candidate)]
    return vote.real ? [{ ...candidate, severity: vote.severity, verify: vote.reason }] : []
  })
  const failed = one.findings.some((finding) => !vm.get(finding.id)) ? 1 : 0
  const verdict = failed ? 'incomplete' : findings.length ? 'findings' : 'no-findings'
  return { ...reviewed, dimensions: ['all'], securityBoundary: null, verdict, findings, rejected: one.findings.length - findings.length, coverage: { files: null, failedDimensions: [], unverifiedBatches: failed }, ...(await extras(verdict, { improvements: one.improvements, outOfScope: one.outOfScope }, reviewed)) }
}

phase('Scope')
const scope = await agent(
  `Map the change ${range} in ${where} (read-only). Count changed files, summarise what the change does${input.brief ? ` against this intent: ${input.brief}` : ''}, say whether it touches a security boundary (untrusted input, auth, permissions, sandbox, IPC or network surface, secrets, process spawning), and pick 3-6 review dimensions that fit this diff (for example correctness, security, tests, concurrency, docs alignment, paradigm), each with a one-line focus. ${RULES} ${ANALYZER_RULE}`,
  { label: 'scope', phase: 'Scope', schema: replySchema(withAnalyzerEvidence(SCOPE), 'Scope'), model: ECON.model, effort: ECON.effort, agentType: 'doctrine:explorer' }
)
if (!scope) return { range, verdict: 'incomplete', findings: [], error: 'scope agent failed; the gate did not run' }
const reviewed = reviewEvidence(scope)
if (reviewed.error) return incompleteReview(reviewed)
const dims = (input.dimensions ? input.dimensions.map((name) => ({ name, focus: name })) : scope.dimensions).slice(0, 6)
if (scope.securityBoundary && !dims.some((d) => /secur/i.test(d.name))) dims.push({ name: 'security', focus: 'the security boundary this diff touches' })
log(`${scope.files} changed files -> ${dims.length} dimension critics${scope.securityBoundary ? ' (security by an auditor)' : ''}`)

phase('Find')
const found = await parallel(dims.map((d, i) => () => agent(
  `Critic gate, dimension "${d.name}" (${d.focus}), on ${reviewed.range} in ${where}. Change summary: ${scope.summary}${input.brief ? ` Intended behaviour: ${input.brief}` : ''}
${reviewContext(reviewed)}
Find defects in this dimension that could change acceptance. ${RULES} Prefix ids with D${i + 1}-.${combinedOn ? ASK_IMPROVE : ''}`,
  { label: `find:${d.name}`, phase: 'Find', schema: replySchema(combinedOn ? FINDINGS_IMPROVE : FINDINGS, 'Findings'), model: stageOf(d.name).model, effort: stageOf(d.name).effort, agentType: /secur/i.test(d.name) ? 'doctrine:auditor' : 'doctrine:critic' }
)))
const pool = { improvements: found.flatMap((r) => r?.improvements || []), outOfScope: found.flatMap((r) => r?.outOfScope || []) }
const failedDimensions = dims.filter((d, i) => !found[i]).map((d) => d.name)
if (failedDimensions.length) log(`Dimensions with no result: ${failedDimensions.join(', ')}`)

// Barrier justified: dedupe across all dimensions before the expensive verification.
const seen = new Set()
const all = []
found.forEach((r, i) => (r?.findings || []).forEach((f) => {
  const key = `${f.location}|${f.title.toLowerCase()}`
  if (!seen.has(key)) { seen.add(key); all.push({ ...f, dimension: dims[i].name }) }
}))

phase('Verify')
const batches = []
for (let i = 0; i < all.length; i += BATCH) batches.push(all.slice(i, i + BATCH))
const lens = (b, l) => agent(
  `Independent verifier (${l} lens) for the critic gate on ${reviewed.range} in ${where} (read-only). ${reviewContext(reviewed)} For EACH finding, open the code and try to REFUTE it: is it real, reachable and in this diff's responsibility? Default real=false when the evidence does not hold. Give a corrected severity.
${JSON.stringify(b, null, 1)}`,
  { label: `verify-${l.split(' ')[0]}`, phase: 'Verify', schema: replySchema(VERDICTS, 'Votes'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
)
const judged = await pipeline(batches, async (b) => {
  const names = ['correctness and reachability', scope.securityBoundary ? 'security and exploitability' : 'impact and severity', 'does it reproduce end to end'].slice(0, TIER >= 3 ? 3 : 2)
  const votes = await parallel(names.map((l) => () => lens(b, l)))
  if (TIER >= 3) {
    const maps = votes.map(votesById)
    const need = 2
    const confirmed = []
    const unverified = []
    for (const finding of b) {
      const received = maps.map((map) => map.get(finding.id)).filter(Boolean)
      const yes = received.filter((vote) => vote.real)
      if (yes.length >= need) {
        confirmed.push({ ...finding, severity: SEV[Math.min(...yes.map((vote) => SEV.indexOf(vote.severity)))], verify: yes.map((vote) => vote.reason).join(' | ') })
      } else if (received.length - yes.length < need) {
        unverified.push(preserveUnverified(finding))
      }
    }
    return { confirmed, unverified }
  }
  const [x, y] = votes
  const vx = votesById(x)
  const vy = votesById(y)
  const ok = []
  const unverified = []
  const disputed = []
  for (const f of b) {
    const p = vx.get(f.id)
    const q = vy.get(f.id)
    if (p && q && p.real && q.real) ok.push({ ...f, severity: SEV[Math.min(SEV.indexOf(p.severity), SEV.indexOf(q.severity))], verify: `${p.reason} | ${q.reason}` })
    else if (!(p && q && !p.real && !q.real)) disputed.push({ finding: f, a: p || null, b: q || null })
  }
  if (disputed.length) {
    const arb = await agent(
      `Arbiter for disputed critic-gate findings on ${reviewed.range} in ${where} (read-only). ${reviewContext(reviewed)} Two verifiers disagreed; read the code and both reasons, then decide real or not, with severity.
${JSON.stringify(disputed, null, 1)}`,
      { label: 'arbiter', phase: 'Verify', schema: replySchema(VERDICTS, 'Votes'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
    )
    const vz = votesById(arb)
    for (const d of disputed) {
      const vote = vz.get(d.finding.id)
      if (!vote) unverified.push(preserveUnverified(d.finding))
      else if (vote.real) ok.push({ ...d.finding, severity: vote.severity, verify: `arbiter: ${vote.reason}` })
    }
  }
  return { confirmed: ok, unverified }
})

phase('Report')
const unverified = judged.flatMap((batch, index) => batch?.unverified ?? batches[index].map(preserveUnverified))
const confirmed = judged.flatMap((batch) => batch?.confirmed ?? [])
const findings = [...confirmed, ...unverified].sort((a, b) => SEV.indexOf(a.severity) - SEV.indexOf(b.severity))
const lostBatches = judged.filter((batch) => !batch || batch.unverified.length).length
if (lostBatches) log(`${lostBatches} verification batch(es) have unverified findings`)
log(`${all.length} raw findings -> ${confirmed.length} confirmed`)
const verdict = failedDimensions.length || lostBatches ? 'incomplete' : findings.length ? 'findings' : 'no-findings'
return {
  ...reviewed,
  dimensions: dims.map((d) => d.name),
  securityBoundary: scope.securityBoundary,
  verdict,
  findings,
  rejected: all.length - findings.length,

  coverage: { files: scope.files, failedDimensions, unverifiedBatches: lostBatches },
  ...(await extras(verdict, pool, reviewed)),
}

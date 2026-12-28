export const meta = {
  name: 'triage-ci',
  description: 'Doctrine CI triage: classify standalone failures or route exact-head PR evidence to the recorded workers',
  whenToUse: 'Red CI on a PR or main with several failing jobs: separate flakes and runner trouble from real failures before dispatching fixes.',
  phases: [
    { title: 'Classify', detail: 'a debugger classifies standalone failures' },
    { title: 'Verify', detail: 'a critic checks standalone classifications; disagreement becomes unknown' },
    { title: 'Route', detail: 'group checks by cause and propose one route per group' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

// doctrine:reply-schemas:begin
const STRICT_REPLIES = {
  Triage: {"type":"object","properties":{"checks":{"type":"array","items":{"type":"object","properties":{"cause":{"type":"string"},"checkId":{"type":"string"},"class":{"type":"string","enum":["flake","infra","real","unknown"]},"confidence":{"type":"string","enum":["high","medium","low"]},"evidence":{"type":"string"},"logPath":{"type":"string"},"name":{"type":"string"},"os":{"type":"string"},"signature":{"type":"string"},"url":{"type":"string"}},"required":["cause","class","confidence","evidence","name","signature"],"additionalProperties":false}},"groups":{"type":"array","items":{"type":"object","properties":{"checkIds":{"type":"array","items":{"type":"string"}},"checks":{"type":"array","items":{"type":"string"}},"class":{"type":"string","enum":["flake","infra","real","unknown"]},"head":{"type":"string"},"pr":{"type":"string"},"repo":{"type":"string"},"route":{},"signature":{"type":"string"}},"required":["checks","class","route","signature"],"additionalProperties":false}}},"required":["checks","groups"],"additionalProperties":false},
  Classification: {"type":"object","properties":{"cause":{"type":"string"},"class":{"type":"string","enum":["flake","infra","real","unknown"]},"confidence":{"type":"string","enum":["high","medium","low"]},"evidence":{"type":"string"},"signature":{"type":"string"}},"required":["cause","class","confidence","evidence","signature"],"additionalProperties":false},
  Verdict: {"type":"object","properties":{"agree":{"type":"boolean"},"class":{"type":"string","enum":["flake","infra","real","unknown"]},"reason":{"type":"string"}},"required":["agree","class","reason"],"additionalProperties":false},
  Routes: {"type":"object","properties":{"groups":{"type":"array","items":{"type":"object","properties":{"checkIds":{"type":"array","items":{"type":"string"}},"checks":{"type":"array","items":{"type":"string"}},"class":{"type":"string","enum":["flake","infra","real","unknown"]},"head":{"type":"string"},"pr":{"type":"string"},"repo":{"type":"string"},"route":{},"signature":{"type":"string"}},"required":["checks","class","route","signature"],"additionalProperties":false}}},"required":["groups"],"additionalProperties":false},
}
// doctrine:reply-schemas:end
const strictReplies = args?.replyFormat === 'ratio-strict-v1'
const replySchema = (legacy, report) => strictReplies ? STRICT_REPLIES[report] : legacy

/*
 * Imperium Doctrine built-in workflow: triage-ci. Class: procedure. Nesting: none (no child workflows).
 * Read-only: root acts on the proposed routes. Standalone triage uses one debugger
 * and verifier per check plus a router, or one debugger at tier 1. PR triage uses
 * the recorded PR pair. A release-train PR also requires a distinct train-wide
 * fixer and returns one aggregate fix route for its real failures.
 *
 * args (object; an array is read as `checks`):
 *   checks      [{ name, checkId?, os?, log?, logPath?, url? }]   optional when pullRequests is given; failing checks with the log text, a saved log file or a run URL
 *   repo        string     optional absolute checkout path at the failing commit
 *   pr          string     optional PR number or URL
 *   head        string     optional exact SHA of the failed PR head
 *   headBranch  string     optional PR head branch; only release/* head branches are release trains
 *   base        string     optional PR base branch for context
 *   owners      { ... }     optional root-recorded PR role locators
 *   classifications { ... }  optional root diagnosis containing the failed head and check classifications
 *   review      { ... }     optional root-recorded classification review from the designated critic
 *   pullRequests [object]  optional multiple independent PR input records
 *   register    string     optional path of the project's flake register or failure-signature register
 *   tier        number     optional intensity 1-3 (default 2): tier 1 is 1 agent (classify and route, unverified)
 *
 * returns {
 *   checks: [{ name, os, class: 'flake' | 'infra' | 'real' | 'unknown', confidence, cause, signature, evidence, disputed }],
 *   groups: [{ signature, class, checks: [name], route: { action, profile, brief, test } }],
 *   failed: [name], handoffs: per-PR evidence and pending actions when given PR inputs,
 * }
 */

// Model per stage at the minimum capable tier (Doctrine minimum-capable rule): ECON (haiku) for explorers and source
// sweeps, SPEC (sonnet) for critics, debuggers, researchers, architects and innovators, FRONT (opus) only for a security
// auditor on a boundary.
const ECON = { model: TIERS.economy, effort: 'low' }
const SPEC = { model: TIERS.specialist, effort: 'medium' }
const FRONT = { model: TIERS.frontier, effort: 'high' }

const a = Array.isArray(args) ? { checks: args } : (args || {})
const TIER = a.tier || 2
const checks = a.checks || []
const where = a.repo ? ` The checkout at the failing commit is ${a.repo}.` : ''
const reg = a.register ? ` Compare with the register at ${a.register}.` : ''
const RULES = 'Read-only: do not rerun jobs, push, comment, merge or edit files. Do not run builds or test suites; read logs and code.'
const CLASSES = ['flake', 'infra', 'real', 'unknown']

const CLASS = {
  type: 'object',
  properties: { class: { type: 'string', enum: CLASSES }, confidence: { type: 'string', enum: ['high', 'medium', 'low'] }, cause: { type: 'string' }, signature: { type: 'string' }, evidence: { type: 'string' } },
  required: ['class', 'confidence', 'cause', 'signature', 'evidence'],
}
const VERDICT = {
  type: 'object',
  properties: { agree: { type: 'boolean' }, class: { type: 'string', enum: CLASSES }, reason: { type: 'string' } },
  required: ['agree', 'class', 'reason'],
}
const ROUTES = {
  type: 'object',
  properties: {
    groups: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          signature: { type: 'string' },
          class: { type: 'string', enum: CLASSES },
          checks: { type: 'array', items: { type: 'string' } },
          route: { type: 'object', properties: { action: { type: 'string' }, profile: { type: 'string' }, brief: { type: 'string' }, test: { type: 'string' } }, required: ['action', 'profile', 'brief', 'test'] },
        },
        required: ['signature', 'class', 'checks', 'route'],
      },
    },
  },
  required: ['groups'],
}

const logOf = (c) => (c.log ? `Log excerpt:\n${c.log.slice(-12000)}` : c.logPath ? `Read the saved log at ${c.logPath} (tail and error matches first).` : c.url ? `Fetch the job log from ${c.url} (tail and error matches first).` : 'No log was given: classify unknown.')

const exactHead = (value) => typeof value === 'string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i.test(value)

const recorded = (value) => typeof value === 'string' && value.trim() !== ''

const jobKey = (job) => recorded(job.checkId) ? job.checkId : JSON.stringify([job.name, job.os || '', job.url || job.logPath || ''])

const routePr = (input) => {
  const jobs = Array.isArray(input.checks) ? input.checks : []
  const train = /^(?:refs\/heads\/)?release\/.+$/.test(input.headBranch || '')
  const locator = (value) => recorded(value) ? value.trim() : ''
  const prImplementer = locator(input.owners?.implementer)
  const critic = locator(input.owners?.critic)
  const trainImplementer = locator(input.owners?.trainImplementer)
  const implementer = train ? trainImplementer : prImplementer
  const paired = recorded(prImplementer) && recorded(critic) && prImplementer !== critic
    && (!train || (recorded(trainImplementer) && trainImplementer !== prImplementer && trainImplementer !== critic))
  const exact = Boolean(input.pr && input.headBranch) && exactHead(input.head)
  const diagnoses = exact && input.classifications?.head === input.head && Array.isArray(input.classifications.checks)
    ? input.classifications.checks : []
  const identities = jobs.map(jobKey)
  const classified = jobs.flatMap((job) => {
    const checkId = jobKey(job)
    if (identities.indexOf(checkId) !== identities.lastIndexOf(checkId)) return []
    const matches = diagnoses.filter((item) => item && jobKey(item) === checkId && item.name === job.name
      && (!item.os || item.os === job.os))
    if (matches.length !== 1) return []
    const item = matches[0]
    return CLASSES.includes(item.class) && recorded(item.signature) && recorded(item.evidence)
      ? [{ ...item, checkId, os: job.os || null, disputed: false }] : []
  })
  const failed = identities.filter((checkId) => !classified.some((item) => item.checkId === checkId))
  const unresolved = [...failed, ...classified.filter((job) => job.class === 'unknown').map((job) => job.checkId)]
  const accepted = input.review?.checks
  const verified = exact && paired && input.review?.head === input.head && locator(input.review.critic) === critic
    && Array.isArray(accepted) && classified.every((item) => {
      const votes = accepted.filter((vote) => vote && jobKey(vote) === item.checkId)
      const vote = votes[0]
      return votes.length === 1 && vote.name === item.name && (!vote.os || vote.os === item.os)
        && vote.class === item.class && vote.signature === item.signature && vote.evidence === item.evidence
    })

  // Group real release-train failures together regardless of their signatures. Other groups stay within this PR.
  const grouped = new Map()
  for (const item of classified) {
    const key = train && item.class === 'real' ? 'train-real' : JSON.stringify([item.class, item.signature])
    if (!grouped.has(key)) grouped.set(key, [])
    grouped.get(key).push(item)
  }
  const groups = [...grouped.entries()].map(([key, group]) => {
    const first = group[0]
    const isReal = first.class === 'real'
    const canRoute = verified && (!isReal || unresolved.length === 0)
    return {
      signature: key === 'train-real' ? key : first.signature,
      class: first.class,
      checks: group.map((job) => job.name),
      checkIds: group.map((job) => job.checkId),
      route: {
        action: !canRoute ? 'hold' : isReal ? (train ? 'resume-train-fixer' : 'fix-round') : first.class === 'unknown' ? 'investigate' : 'rerun',
        profile: isReal ? 'doctrine:implementer' : 'root',
        owner: isReal ? implementer || null : null,
        role: isReal && train ? 'train-implementer' : isReal ? 'pr-implementer' : 'root',
        brief: group.map((job) => `${job.name}${job.os ? ` (${job.os})` : ''}: ${job.cause}. Evidence: ${job.evidence}`).join('\n'),
        test: isReal ? 'Keep or add a regression check for each distinct cause on this exact head.' : '',
      },
    }
  })
  const action = !exact ? 'verify-pr-head' : !paired ? 'bind-pr-owners' : unresolved.length ? 'classify-pr-ci'
    : !verified ? 'confirm-classifications' : 'apply-reviewed-routes'
  return {
    checks: verified && !unresolved.length ? classified : [],
    groups,
    failed: verified ? unresolved : identities,
    handoff: {
      action, train, repo: input.repo || null, pr: input.pr || null, head: input.head || null,
      headBranch: input.headBranch || null, base: input.base || null, implementer: implementer || null, critic: critic || null,
      prImplementer: prImplementer || null, trainImplementer: train ? trainImplementer || null : null, classified, unresolved,
      checks: jobs.map((job) => ({
        name: job.name, checkId: jobKey(job), os: job.os, logPath: job.logPath, url: job.url,
        excerpt: typeof job.log === 'string' ? job.log.slice(-2000) : null,
      })),
      next: 'Root checks the exact PR head. Resolve missing or unknown diagnoses before fixes and reuse the recorded critic to confirm the full classification set.',
    },
  }
}

if (a.pr != null || Array.isArray(a.pullRequests)) {
  phase('Route')
  const records = Array.isArray(a.pullRequests) ? a.pullRequests : [a]
  const results = records.filter((record) => record && typeof record === 'object').map(routePr)
  return {
    checks: results.flatMap((entry) => entry.checks.map((check) =>
      ({ ...check, repo: entry.handoff.repo, pr: entry.handoff.pr, head: entry.handoff.head }))),
    groups: results.flatMap((entry) => entry.groups.map((group) =>
      ({ ...group, repo: entry.handoff.repo, pr: entry.handoff.pr, head: entry.handoff.head }))),
    failed: results.flatMap((entry) => entry.failed),
    handoffs: results.map((entry) => entry.handoff),
  }
}

// Tier 1 ("cook"): 1 agent in total. One debugger classifies every check and proposes the routes; no verifier.
if (TIER <= 1) {
  log(`tier 1: ${checks.length} failing checks -> 1 debugger (classify and route, unverified)`)
  phase('Classify')
  const ALL = {
    type: 'object',
    properties: {
      checks: { type: 'array', items: { type: 'object', properties: { name: { type: 'string' }, ...CLASS.properties }, required: ['name', ...CLASS.required] } },
      groups: ROUTES.properties.groups,
    },
    required: ['checks', 'groups'],
  }
  const one = await agent(
    `Triage these failing CI checks${a.pr ? ` (PR ${a.pr})` : ''}.${where}${reg} Classify each as flake (timing, ordering or a shared resource), infra (runner, network, quota, toolchain or cache), real (deterministic breakage) or unknown, with cause, an exact failure signature and evidence. Then group checks that share a cause and propose one route per group (real: a doctrine:implementer fix brief naming the test that would have caught it; flake: a register entry and a rerun proposal; infra: the runner action; unknown: a doctrine:debugger reproduction brief). Do not act on any route. ${RULES}
${checks.map((c) => `## ${c.name}${c.os ? ` (${c.os})` : ''}\n${logOf(c)}`).join('\n\n')}`,
    { label: 'triage', phase: 'Route', schema: replySchema(ALL, 'Triage'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:debugger' }
  )
  const got = (one?.checks || []).map((c) => ({ os: (checks.find((x) => x.name === c.name) || {}).os || null, ...c, disputed: false }))
  return { checks: got, groups: one?.groups || [], failed: checks.filter((c) => !got.find((r) => r.name === c.name)).map((c) => c.name) }
}

log(`${checks.length} failing checks -> ${checks.length} debuggers + ${checks.length} verifiers + 1 router (tier ${TIER})`)
phase('Classify')
const results = await pipeline(
  checks,
  (c) => agent(
    `Classify the failing CI check "${c.name}"${c.os ? ` on ${c.os}` : ''}${a.pr ? ` (PR ${a.pr})` : ''}.${where}${reg}
flake: passes on rerun or depends on timing, ordering or a shared resource; infra: runner, network, quota, toolchain download or cache trouble outside the code; real: the change or the base breaks the build or a test deterministically; unknown: the evidence does not decide. Give the cause, a short exact failure signature (the decisive error line) and the evidence. ${RULES}
${logOf(c)}`,
    { label: `classify:${c.name}`, phase: 'Classify', schema: replySchema(CLASS, 'Classification'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:debugger' }
  ),
  async (r, c) => {
    if (!r) return null
    const v = await agent(
      `Second opinion on a CI triage. Check "${c.name}"${c.os ? ` on ${c.os}` : ''} was classified ${r.class} (${r.confidence}): ${r.cause}. Evidence: ${r.evidence}.${where}
Try to refute it: could a "flake" or "infra" failure really be a deterministic bug the change introduced, or a "real" failure be runner trouble? ${RULES}
${logOf(c)}`,
      { label: `verify:${c.name}`, phase: 'Verify', schema: replySchema(VERDICT, 'Verdict'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
    )
    const disputed = !!v && !v.agree && v.class !== r.class
    return { name: c.name, os: c.os || null, ...r, class: disputed ? 'unknown' : r.class, disputed, ...(disputed ? { cause: `${r.cause} | disputed: ${v.reason}` } : {}) }
  }
)
const classified = results.filter(Boolean)
const failed = checks.filter((c) => !classified.find((r) => r.name === c.name)).map((c) => c.name)
if (failed.length) log(`Checks not classified (agent failed): ${failed.join(', ')}`)

// Barrier justified: grouping by shared cause needs every classification.
phase('Route')
const routes = classified.length ? await agent(
  `Route CI failures for root. Group the classified checks that share a cause (same signature or same root cause across OSes), then propose one route per group:
- real: a fix brief for doctrine:implementer (or doctrine:debugger first when the cause is unclear) naming the files and the test that would have caught it;
- flake: a flake-register entry and a rerun proposal (do not rerun), plus a fix brief if it recurs;
- infra: the runner or service action for root (restart, quota, cache) and whether to rerun;
- unknown: a doctrine:debugger reproduction brief.
Do not act on any route. ${RULES}
${JSON.stringify(classified, null, 1)}`,
  { label: 'route', phase: 'Route', schema: replySchema(ROUTES, 'Routes'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:debugger' }
) : null

return { checks: classified, groups: routes?.groups || [], failed }

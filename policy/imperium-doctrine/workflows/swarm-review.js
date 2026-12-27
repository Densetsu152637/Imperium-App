export const meta = {
  name: 'swarm-review',
  description: 'Doctrine swarm review: partition repos by reading budget, critics per partition and auditors on security boundaries, two-lens verification, completeness critic, PR-sized fix nodes',
  whenToUse: 'A whole-repo or multi-repo code review or audit too large for one reviewer; pass partitions or let a scout compute them.',
  phases: [
    { title: 'Scout', detail: 'one explorer per repo without given partitions: size the code and cut partitions by reading budget' },
    { title: 'Review', detail: 'one critic per partition; an auditor too on security boundaries' },
    { title: 'Verify', detail: 'two independent lenses per partition batch; arbiter on disagreement' },
    { title: 'Complete', detail: 'per-repo completeness critic for cross-partition gaps, verified the same way' },
    { title: 'Synthesize', detail: 'dedupe confirmed findings into PR-sized fix nodes' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

// doctrine:reply-schemas:begin
const STRICT_REPLIES = {
  Scout: {"type":"object","properties":{"partitions":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"lines":{"type":"integer"},"scope":{"type":"string"},"sec":{"type":"boolean"}},"required":["id","lines","scope","sec"],"additionalProperties":false}},"skipped":{"type":"array","items":{"type":"string"}}},"required":["partitions","skipped"],"additionalProperties":false},
  Review: {"type":"object","properties":{"coverage":{"type":"string"},"findings":{"type":"array","items":{"type":"object","properties":{"category":{"type":"string"},"evidence":{"type":"string"},"fix":{"type":"string"},"id":{"type":"string"},"impact":{"type":"string"},"location":{"type":"string"},"severity":{"type":"string","enum":["critical","high","medium","low"]},"title":{"type":"string"}},"required":["category","evidence","fix","id","impact","location","severity","title"],"additionalProperties":false}}},"required":["coverage","findings"],"additionalProperties":false},
  Votes: {"type":"object","properties":{"verdicts":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"real":{"type":"boolean"},"reason":{"type":"string"},"severity":{"type":"string","enum":["critical","high","medium","low"]}},"required":["id","real","reason","severity"],"additionalProperties":false}}},"required":["verdicts"],"additionalProperties":false},
  Synthesis: {"type":"object","properties":{"nodes":{"type":"array","items":{"type":"object","properties":{"acceptance":{"type":"array","items":{"type":"string"}},"findings":{"type":"array","items":{"type":"string"}},"id":{"type":"string"},"repo":{"type":"string"},"security":{"type":"boolean"},"severity":{"type":"string","enum":["critical","high","medium","low"]},"title":{"type":"string"}},"required":["acceptance","findings","id","repo","security","severity","title"],"additionalProperties":false}},"summary":{"type":"string"}},"required":["nodes","summary"],"additionalProperties":false},
}
// doctrine:reply-schemas:end
const strictReplies = args?.replyFormat === 'ratio-strict-v1'
const replySchema = (legacy, report) => strictReplies ? STRICT_REPLIES[report] : legacy

/*
 * Imperium Doctrine built-in workflow: swarm-review (the REVIEW-2 pattern). Read-only; never edits, pushes or merges.
 * Class: feature swarm (a whole-repo audit, opt-in). Nesting: none (no child workflows).
 *
 * args (object; a string or string array is read as repo roots):
 *   repos       [{ name, root, ref? }] or [root, ...]   checkouts to review (detached snapshot worktrees are best)
 *   partitions  [{ id, repo, root, scope, sec }]        optional; repos with none get a Scout pass
 *   budget      number                                  optional reading budget per reviewer, in lines (default 6000)
 *   rules       string                                  optional extra review rules (paradigm reference, house rules)
 *   known       [string]                                optional in-flight defects to mark "known", not re-report
 *   report      string                                  optional absolute path for the synthesizer's Markdown report
 *   tier        number                                  optional intensity 1-3 (default 2). Tier 1: at most 3 agents (2 critics,
 *                                                       unverified findings, 1 synthesizer; scopes beyond 2 logged as not
 *                                                       reviewed). Tier 3: three verify lenses (majority) and completeness
 *                                                       loop-until-dry (at most 3 rounds per repo)
 *   noBuilds    boolean                                 default true: reviewers do not build (the machine may be CPU-bound)
 *
 * returns {
 *   coverage:     { partitions, reviewed, failed: [id], skipped: [string] },
 *   perPartition: [{ id, repo, coverage, raw, confirmed }],
 *   completeness: [{ repo, confirmed }],
 *   findings:     [{ id, repo, severity, category, title, location, evidence, impact, fix, verify }],
 *   synthesis:    { summary, nodes: [{ id, title, repo, severity, security, findings: [id], acceptance: [string] }] } | null,
 * }
 */

// Model per stage at the minimum capable tier (Doctrine minimum-capable rule): ECON (haiku) for explorers and source
// sweeps, SPEC (sonnet) for critics, debuggers, researchers, architects and innovators, FRONT (opus) only for a security
// auditor on a boundary.
const ECON = { model: TIERS.economy, effort: 'low' }
const SPEC = { model: TIERS.specialist, effort: 'medium' }
const FRONT = { model: TIERS.frontier, effort: 'high' }

const input = typeof args === 'string' ? { repos: [args] } : Array.isArray(args) ? { repos: args } : (args || {})
const listedRepos = (input.repos || []).map((r, i) => (typeof r === 'string' ? { name: r.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || `repo-${i + 1}`, root: r } : r))
// Names are compared without case. Repositories that share one are named by their checkout, so that neither gets the
// other's partitions; a partition whose name then fits none, and has no root of its own, is reported as skipped.
const low = (value) => String(value).toLowerCase()
const repos = listedRepos.map((r) => (listedRepos.filter((o) => low(o.name) === low(r.name)).length > 1 ? { ...r, name: r.root } : r))
const placed = (input.partitions || []).map((p) => ({ ...p, repo: repos.find((r) => low(r.name) === low(p.repo))?.name ?? p.repo }))
const fits = (p) => !repos.length || p.root || repos.some((r) => r.name === p.repo)
const given = placed.filter(fits)
const unplaced = placed.filter((p) => !fits(p)).map((p) => `${p.id}: repo "${p.repo}" names no single listed repository`)
const TIER = input.tier || 2
const BUDGET = input.budget || 6000
const known = (input.known || []).length ? ` Known in-flight defects (mark "known", do not report as new): ${input.known.join('; ')}.` : ''
const RULES = `Read-only: do not edit files, commit, push or merge.${input.noBuilds === false ? ' Builds, tests and local-model runs take a hardware lock lease (CPU, RAM, disk; GPU and VRAM for local models), queue on refusal and never bypass it.' : ' Do not run builds or test suites (the machine may be CPU-bound); read, grep and reason.'} Every finding needs path:line, a decisive excerpt or reasoning, the real impact and the smallest fix. No style nitpicks.${known}${input.rules ? ` ${input.rules}` : ''}`

const SEV = ['critical', 'high', 'medium', 'low']
const FINDING = {
  type: 'object',
  properties: {
    id: { type: 'string' },
    severity: { type: 'string', enum: SEV },
    category: { type: 'string', enum: ['security', 'correctness', 'concurrency', 'data-loss', 'reliability', 'resource-leak', 'tests', 'stale-docs', 'paradigm', 'dead-code', 'other'] },
    title: { type: 'string' },
    location: { type: 'string' },
    evidence: { type: 'string' },
    impact: { type: 'string' },
    fix: { type: 'string' },
  },
  required: ['id', 'severity', 'category', 'title', 'location', 'evidence', 'impact', 'fix'],
}
const REVIEW = { type: 'object', properties: { coverage: { type: 'string' }, findings: { type: 'array', items: FINDING } }, required: ['coverage', 'findings'] }
const VERDICTS = {
  type: 'object',
  properties: {
    verdicts: {
      type: 'array',
      items: { type: 'object', properties: { id: { type: 'string' }, real: { type: 'boolean' }, severity: { type: 'string', enum: SEV }, reason: { type: 'string' } }, required: ['id', 'real', 'severity', 'reason'] },
    },
  },
  required: ['verdicts'],
}
const PARTS = {
  type: 'object',
  properties: {
    partitions: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, scope: { type: 'string' }, sec: { type: 'boolean' }, lines: { type: 'number' } }, required: ['id', 'scope', 'sec', 'lines'] } },
    skipped: { type: 'array', items: { type: 'string' } },
  },
  required: ['partitions', 'skipped'],
}
const NODES = {
  type: 'object',
  properties: {
    summary: { type: 'string' },
    nodes: {
      type: 'array',
      items: {
        type: 'object',
        properties: { id: { type: 'string' }, title: { type: 'string' }, repo: { type: 'string' }, severity: { type: 'string', enum: SEV }, security: { type: 'boolean' }, findings: { type: 'array', items: { type: 'string' } }, acceptance: { type: 'array', items: { type: 'string' } } },
        required: ['id', 'title', 'repo', 'severity', 'security', 'findings', 'acceptance'],
      },
    },
  },
  required: ['summary', 'nodes'],
}

const scout = (repo) => agent(
  `Scout for a swarm review of ${repo.name} at ${repo.root}${repo.ref ? ` @ ${repo.ref}` : ''} (read-only). Size the reviewable code (source, tests, specs; skip vendored, generated and lock files) and cut it into partitions of about ${BUDGET} lines each, one reviewer's reading budget, along module boundaries so each partition is coherent. Mark sec=true for partitions that hold a security boundary (untrusted input, auth, permissions, sandbox, IPC or network surface, secrets, process spawning). Ids are ${repo.name}-01, -02, ... List anything you skipped and why. ${RULES}`,
  { label: `scout:${repo.name}`, phase: 'Scout', schema: replySchema(PARTS, 'Scout'), model: ECON.model, effort: ECON.effort, agentType: 'doctrine:explorer' }
)

const review = (u) => agent(
  `Swarm review, partition ${u.id} of ${u.repo}. Checkout: ${u.root}. Scope: ${u.scope}.
Review every file in scope for defects that matter: security, correctness, concurrency (deadlocks, races, cancellation), data loss, reliability (swallowed errors, missing timeouts), resource leaks, tests that do not test what they claim, stale docs and paradigm violations. ${RULES}
Prefix finding ids with ${u.id}-. Report honest coverage: what you read and what you skipped.`,
  { label: `review:${u.id}`, phase: 'Review', schema: replySchema(REVIEW, 'Review'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
)

const audit = (u) => agent(
  `Swarm review, SECURITY pass on partition ${u.id} of ${u.repo}. Checkout: ${u.root}. Scope: ${u.scope}.
Enumerate the trust boundaries in scope, then hunt for authority widening, fail-open paths, injection (shell, path, prompt-to-tool), TOCTOU, symlink escapes, unbounded resource use a peer can trigger, unsafe defaults and secret handling. Think like an attacker who controls model output, repository content or a remote peer. ${RULES}
Prefix ids with ${u.id}-S.`,
  { label: `audit:${u.id}`, phase: 'Review', schema: replySchema(REVIEW, 'Review'), model: FRONT.model, effort: FRONT.effort, agentType: 'doctrine:auditor' }
)

const verify = (u, findings, lens) => agent(
  `Independent verifier (${lens} lens) for partition ${u.id} of ${u.repo}, checkout ${u.root} (read-only). For EACH finding, open the cited code and try to REFUTE it under the ${lens} lens: does the code really do this, is the impact real and reachable, is it handled elsewhere, is it a known in-flight defect? Default real=false when the evidence does not hold. Give a corrected severity.
Findings:
${JSON.stringify(findings, null, 1)}`,
  { label: `verify-${lens.split(' ')[0]}:${u.id}`, phase: 'Verify', schema: replySchema(VERDICTS, 'Votes'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
)

const arbitrate = (u, disputed) => agent(
  `Arbiter for disputed findings in ${u.id} of ${u.repo} (checkout ${u.root}, read-only). Two verifiers disagreed. For each, read the code and both reasons, then decide real or not, with severity.
${JSON.stringify(disputed, null, 1)}`,
  { label: `arbiter:${u.id}`, phase: 'Verify', schema: replySchema(VERDICTS, 'Votes'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
)

// Lenses verify the whole partition batch at once (not one agent per finding). Tier 2: two lenses must agree, an
// arbiter settles disagreement. Tier 3: a third lens joins and the majority decides.
const LENSES = (u) => [
  'correctness and reachability',
  u.sec ? 'security and exploitability' : 'impact and severity',
  'does it reproduce from the code path end to end',
].slice(0, TIER >= 3 ? 3 : 2)
const decide = async (u, findings) => {
  if (!findings.length) return []
  const votes = await parallel(LENSES(u).map((l) => () => verify(u, findings, l)))
  if (votes.length !== 2) {
    const maps = votes.map((v) => Object.fromEntries((v?.verdicts || []).map((x) => [x.id, x])))
    const need = Math.floor(votes.length / 2) + 1
    return findings.flatMap((f) => {
      const yes = maps.map((m) => m[f.id]).filter((x) => x && x.real)
      return yes.length >= need ? [{ ...f, severity: SEV[Math.min(...yes.map((x) => SEV.indexOf(x.severity)))], verify: yes.map((x) => x.reason).join(' | ') }] : []
    })
  }
  const [a, b] = votes
  const va = Object.fromEntries((a?.verdicts || []).map((v) => [v.id, v]))
  const vb = Object.fromEntries((b?.verdicts || []).map((v) => [v.id, v]))
  const agreed = []
  const disputed = []
  for (const f of findings) {
    const x = va[f.id]
    const y = vb[f.id]
    if (x && y && x.real && y.real) agreed.push({ ...f, severity: SEV[Math.min(SEV.indexOf(x.severity), SEV.indexOf(y.severity))], verify: `${x.reason} | ${y.reason}` })
    else if (!(x && y && !x.real && !y.real)) disputed.push({ finding: f, a: x || null, b: y || null })
  }
  if (disputed.length) {
    const arb = await arbitrate(u, disputed)
    const vc = Object.fromEntries((arb?.verdicts || []).map((v) => [v.id, v]))
    for (const d of disputed) if (vc[d.finding.id]?.real) agreed.push({ ...d.finding, severity: vc[d.finding.id].severity, verify: `arbiter: ${vc[d.finding.id].reason}` })
    const lost = disputed.filter((d) => !vc[d.finding.id]).length
    if (lost) log(`${u.id}: ${lost} disputed finding(s) got no arbiter verdict and were dropped`)
  }
  return agreed
}

const reviewPartition = async (u) => {
  const [rev, aud] = await parallel([() => review(u), ...(u.sec ? [() => audit(u)] : [])])
  if (!rev) log(`${u.id}: review agent failed`)
  const findings = [...(rev?.findings || []), ...(aud?.findings || [])]
  return { id: u.id, repo: u.repo, coverage: rev?.coverage || 'review agent failed', raw: findings.length, confirmed: await decide(u, findings) }
}

const skipped = []
// Completeness: one critic per repo; at tier 3 it repeats until a round confirms nothing new (loop-until-dry, at most
// 3 rounds, the cap logged).
const completeRepo = async (repo, parts) => {
  const confirmed = parts.flatMap((p) => p.confirmed.map((f) => `${f.id} ${f.severity} ${f.location} ${f.title}`))
  const found = []
  const ROUNDS = TIER >= 3 ? 3 : 1
  for (let round = 1; round <= ROUNDS; round++) {
    const extra = await agent(
      `Completeness critic (round ${round}) for the swarm review of ${repo.name} (checkout ${repo.root}, read-only). The partitions below were reviewed in isolation. Find what they structurally could not see: defects in cross-partition interactions (protocol vs client, API vs consumers, config vs readers, spec vs implementation), areas their coverage notes admit skipping, and gaps between the confirmed findings. Do not repeat confirmed findings. ${RULES}
Prefix ids with ${repo.name}-X${round}.
Coverage:
${parts.map((p) => `${p.id}: ${p.coverage}`).join('\n')}
Already confirmed:
${[...confirmed, ...found.map((f) => `${f.id} ${f.severity} ${f.location} ${f.title}`)].join('\n') || '(none)'}`,
      { label: `complete:${repo.name}:${round}`, phase: 'Complete', schema: replySchema(REVIEW, 'Review'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
    )
    const fresh = await decide({ id: `${repo.name}-X${round}`, repo: repo.name, root: repo.root, sec: true }, extra?.findings || [])
    found.push(...fresh)
    if (!fresh.length) break
    if (round === ROUNDS && ROUNDS > 1) log(`${repo.name}: completeness still finding defects after ${ROUNDS} rounds (cap); re-run to continue`)
  }
  return { repo: repo.name, confirmed: found }
}

// Tier 1 ("cook"): at most 3 agents in total. Up to 2 critics (one per partition or repo, the rest logged as not
// reviewed) with no separate verifier, auditor, scout or completeness pass, then 1 synthesizer when there are findings.
if (TIER <= 1) {
  const all = given.length
    ? given.map((p) => ({ ...p, root: p.root || (repos.find((r) => r.name === p.repo) || {}).root }))
    : repos.map((r) => ({ id: `${r.name}-01`, repo: r.name, root: r.root, sec: false, scope: 'the whole repository: prioritise security boundaries and recently changed code, and say what you did not read' }))
  const units = all.slice(0, 2)
  const dropped = all.slice(2).map((u) => u.id)
  log(`tier 1: ${all.length} scope(s) -> ${units.length} critic(s) + at most 1 synthesizer, findings unverified${dropped.length ? `; not reviewed (tier-1 cap): ${dropped.join(', ')}` : ''}`)
  phase('Review')
  const res = await parallel(units.map((u) => () => review(u)))
  const parts = units.map((u, k) => ({ id: u.id, repo: u.repo, coverage: res[k]?.coverage || 'review agent failed', raw: (res[k]?.findings || []).length, confirmed: (res[k]?.findings || []).map((f) => ({ ...f, verify: 'unverified (tier 1)' })) }))
  const findings = parts.flatMap((p) => p.confirmed.map((f) => ({ ...f, repo: p.repo })))
  phase('Synthesize')
  const synthesis = findings.length ? await agent(
    `Group these unverified swarm-review findings into fix nodes (one node = one PR, sized as a minor set, a few medium fixes or one large fix, with boolean acceptance checks); mark each finding's node and keep severities. Write no files; do not edit code, commit, push or merge.
${JSON.stringify(findings, null, 1)}`,
    { label: 'synthesize', phase: 'Synthesize', schema: replySchema(NODES, 'Synthesis'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:architect' }
  ) : null
  return {
    coverage: { partitions: all.length, reviewed: parts.filter((p, k) => res[k]).length, failed: units.filter((u, k) => !res[k]).map((u) => u.id), skipped: [...unplaced, ...dropped.map((d) => `${d}: tier-1 cap`)] },
    perPartition: parts.map((p) => ({ id: p.id, repo: p.repo, coverage: p.coverage, raw: p.raw, confirmed: p.confirmed.length })),
    completeness: [],
    findings,
    synthesis,
  }
}

// Per repo, with no barrier between repos: partitions (given or scouted) -> review+verify pipeline -> completeness.
phase('Scout')
const perRepo = await pipeline(
  repos,
  async (repo) => {
    const mine = given.filter((p) => p.repo === repo.name).map((p) => ({ root: repo.root, ...p }))
    if (mine.length) return mine
    const s = await scout(repo)
    if (!s) { log(`${repo.name}: scout failed; repo not reviewed`); skipped.push(`${repo.name}: scout failed`); return [] }
    skipped.push(...s.skipped.map((x) => `${repo.name}: ${x}`))
    log(`${repo.name}: ~${s.partitions.reduce((n, p) => n + p.lines, 0)} lines / ${BUDGET}-line budget -> ${s.partitions.length} partitions (${s.partitions.filter((p) => p.sec).length} with an auditor)`)
    return s.partitions.map((p) => ({ ...p, repo: repo.name, root: repo.root }))
  },
  async (units, repo) => ({ repo, units, parts: (await pipeline(units, reviewPartition)).filter(Boolean) }),
  async (r) => ({ ...r, completeness: r.parts.length ? await completeRepo(r.repo, r.parts) : null })
)

const done = perRepo.filter(Boolean)
const allUnits = done.flatMap((r) => r.units)
const parts = done.flatMap((r) => r.parts)
const failed = allUnits.filter((u) => !parts.find((p) => p.id === u.id)).map((u) => u.id)
if (failed.length) log(`Partitions with no result (re-run needed): ${failed.join(', ')}`)
if (skipped.length) log(`Skipped by scouts: ${skipped.length} area(s); see coverage.skipped`)

phase('Synthesize')
const findings = [
  ...parts.flatMap((p) => p.confirmed.map((f) => ({ ...f, repo: p.repo }))),
  ...done.filter((r) => r.completeness).flatMap((r) => r.completeness.confirmed.map((f) => ({ ...f, repo: r.completeness.repo }))),
]
log(`Confirmed ${findings.length} findings across ${parts.length} partitions (+ completeness)`)

const synthesis = findings.length ? await agent(
  `Synthesize swarm-review results for ${repos.map((r) => `${r.name} (${r.root}${r.ref ? ` @ ${r.ref}` : ''})`).join(', ')}.
1. Deduplicate findings that are the same defect.
2. Group them into fix nodes (one node = one PR: one implementer, one critic gate, boolean acceptance checks verifiable in CI; each node is a minor set of related fixes, a few medium fixes or one large fix, so collate small same-area fixes into one minor-set node and never make one node per finding; security-relevant marked). Order critical and high security first.
${input.report ? `3. Write the full report (every confirmed finding with location, evidence, fix and its node) as Markdown to ${input.report}; write nothing else.` : '3. Write no files.'}
Do not edit code, commit, push or merge.
Findings:
${JSON.stringify(findings, null, 1)}`,
  { label: 'synthesize', phase: 'Synthesize', schema: replySchema(NODES, 'Synthesis'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:architect' }
) : null

return {
  coverage: { partitions: allUnits.length, reviewed: parts.length, failed, skipped: [...unplaced, ...skipped] },
  perPartition: parts.map((p) => ({ id: p.id, repo: p.repo, coverage: p.coverage, raw: p.raw, confirmed: p.confirmed.length })),
  completeness: done.filter((r) => r.completeness).map((r) => ({ repo: r.completeness.repo, confirmed: r.completeness.confirmed.length })),
  findings,
  synthesis,
}

export const meta = {
  name: 'pr-backlog-sweep',
  description: 'Doctrine PR backlog sweep: read the facts of every open PR, triage every failing check once, and route each PR to an action; in deps mode route dependency verdicts to the recorded critic; reruns, closes and merges nothing',
  whenToUse: 'Several open PRs across repositories (or a dependabot batch) that need one status table and a next action each, before root updates branches, reruns, fixes or merges.',
  phases: [
    { title: 'Facts', detail: 'one explorer per repository reads each PR: base, head branch, behind count, mergeable, run head versus current head, checks' },
    { title: 'Classify', detail: 'child triage-ci once over every failing check of every PR' },
    { title: 'Route', detail: 'code assigns one action per PR and orders PRs that touch the same file; deps mode uses recorded critic verdicts' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: pr-backlog-sweep. Read-only: it never reruns jobs, updates branches, closes,
 * pushes or merges; root acts on the returned actions. Class: procedure. Nesting: composite with one child type
 * (triage-ci), called exactly once per run when any check fails; under Claude Code it cannot itself be a child.
 * One explorer reads each repository. CI and dependency verdicts stay with the recorded PR pair.
 * Tier 1 sweeps one repository in at most 2 agents, including any standalone child allowance.
 *
 * `class` is proof | green | stale-green | pending | flake | infra | real | unknown | conflicting. Actions: merge-local-proof, merge-train,
 * update-branch (to the update-branch node or fix-round), fix-round, resume-train-fixer, close, park, wait, rerun, hand-merge-security,
 * act-fallback. act-fallback (Local act fallback rule): every failing check is on the current head, has a recorded
 * cause outside the revision (runner outage, billing, quota), none is required by branch protection, and no local
 * act rehearsal of that head failed. Root then runs the act rehearsal and decides; the script never runs act.
 * Root alone reruns, closes, merges and hand-merges security PRs. Facts (heads, counts, files) come from the
 * explorer's reads of the forge, not from a leaf's opinion; routing and ordering are computed here.
 *
 * args (object):
 *   repos           [{ name, slug, base, path, mergeEvidence }]   repositories to sweep (slug is owner/name, path an absolute
 *                                                  checkout; mergeEvidence 'local-proof' only when that is the stricter of the
 *                                                  session-start value and `local-proof.mjs setting` there, else hosted-ci)
 *   prs             [number | { repo, n }]         optional: only these PRs (a bare number applies to every repo). Here and
 *                                                  in actRehearsals repo is owner/name; a bare name counts only when unique
 *   mode            string                         default 'backlog'. 'deps' adds a verdict per dependency bump
 *   triageRecords   { ... }                         optional recorded workers, CI and dependency verdicts keyed by owner/repo#PR;
 *                                                  localProof { head, critic, receiptVerified, converged, ordinary } is what root
 *                                                  verified for merge evidence; without ordinary: true the PR is security work
 *   register        string                         optional flake or failure-signature register path (passed to triage-ci)
 *   securityLabels  [string]                       optional labels that make a PR security-boundary: root hand-merges it
 *   macosCancelHours number                        optional: a macOS cancellation older than this is infra (default 6)
 *   actRehearsals  [{ repo, n, head, passed }]     optional: local act rehearsals root already ran, one per exact head
 *                                                  (passed false means the failure reproduced in act)
 *   ceiling         string                         optional cap (economy, specialist or frontier, default frontier)
 *   tier            number                         optional intensity 1-3 (default 2)
 *
 * returns {
 *   prs: [{ repo (owner/name), n, class, evidence, action, after }],
 *   chains: [[{ repo, n }]],        (PRs that touch a common file, in merge order)
 *   closeCandidates: [{ repo, n, reason }],
 *   ownerDecisions: [string],
 *   unverified: [string],
 *   verified: boolean,              (false at tier 1 or whenever anything is unverified)
 *   pushed: false, triageHandoffs: CI and dependency requests keyed by exact PR head,
 * }
 */

const a = args || {}
const TIER = a.tier || 2
const MODE = a.mode === 'deps' ? 'deps' : 'backlog'
const SEC = (a.securityLabels || []).map((s) => String(s).toLowerCase())
const MACOS_HOURS = a.macosCancelHours || 6
const RANK = { economy: 0, specialist: 1, frontier: 2 }
const MODELS = [TIERS.economy, TIERS.specialist, TIERS.frontier]
const CAP = RANK[a.ceiling] ?? 2
const modelFor = (want) => MODELS[Math.min(RANK[want] ?? 1, CAP)]
// GitHub ignores case in owner/name. A repository listed twice is one, under the stricter setting.
const lower = (value) => String(value).toLowerCase()
const listed = new Map()
for (const r of a.repos || []) {
  const first = listed.get(lower(r.slug))
  listed.set(lower(r.slug), first ? { ...first, mergeEvidence: first.mergeEvidence === r.mergeEvidence ? r.mergeEvidence : 'hosted-ci' } : r)
}
const allRepos = [...listed.values()]
const repos = TIER <= 1 ? allRepos.slice(0, 1) : allRepos
// A repository is identified by owner/name everywhere; a bare name is read only when no other repository has it.
const namedBy = (id) => [...new Set((a.repos || []).filter((r) => r.name === id).map((r) => lower(r.slug)))]
const slugOf = (id) => {
  const key = listed.has(lower(id)) ? lower(id) : namedBy(id).length === 1 ? namedBy(id)[0] : null
  return key ? listed.get(key).slug : id
}
const only = (a.prs || []).map((p) => (typeof p === 'object' ? { ...p, repo: p.repo && slugOf(p.repo) } : { n: p }))
const RULES = 'Read-only: do not rerun jobs, update branches, comment, close, push or merge. Use the forge CLI for reads only. End the separate leaf report with a valid doctrine-result/1 fenced JSON block. Return only the supplied stage schema in the structured response.'

const PR_FACTS = {
  type: 'object',
  properties: {
    n: { type: 'number' },
    title: { type: 'string' },
    labels: { type: 'array', items: { type: 'string' } },
    mergeable: { type: 'string', enum: ['MERGEABLE', 'CONFLICTING', 'UNKNOWN'] },
    behind: { type: 'number' },
    headSha: { type: 'string' },
    headBranch: { type: 'string' },
    baseBranch: { type: 'string' },
    lastRunHeadSha: { type: 'string' },
    files: { type: 'array', items: { type: 'string' } },
    dependency: { type: 'boolean' },
    bump: { type: 'string', enum: ['patch', 'minor', 'major', 'none'] },
    dataFormat: { type: 'boolean' },
    checks: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          name: { type: 'string' },
          checkId: { type: 'string' },
          os: { type: 'string' },
          state: { type: 'string', enum: ['success', 'failure', 'pending', 'cancelled'] },
          ageHours: { type: 'number' },
          outageCause: { type: 'string' },
          required: { type: 'boolean' },
          logPath: { type: 'string' },
          url: { type: 'string' },
        },
        required: ['name', 'state'],
      },
    },
  },
  required: ['n', 'labels', 'mergeable', 'behind', 'headSha', 'lastRunHeadSha', 'files', 'checks'],
}
const FACTS = { type: 'object', properties: { prs: { type: 'array', items: PR_FACTS } }, required: ['prs'] }
const ACTION_OF = { merge: 'merge-train', 'merge-after-rerun': 'rerun', fix: 'fix-round', close: 'close' }

const unverified = []
for (const id of new Set(only.map((p) => p.repo).filter(Boolean))) {
  if (namedBy(id).length > 1) unverified.push(`"${id}" names more than one repository; give owner/name`)
}
if (TIER <= 1 && allRepos.length > 1) unverified.push(`tier 1 swept ${repos[0]?.slug}; not swept: ${allRepos.slice(1).map((r) => r.slug).join(', ')}`)

// Stage 1: facts, one Economy explorer per repository.
phase('Facts')
log(`${repos.length} repositories -> ${repos.length} explorers (tier ${TIER}, mode ${MODE})`)
const filter = only.length ? ` Only these PRs: ${only.map((p) => (p.repo ? `${p.repo}#${p.n}` : `#${p.n}`)).join(', ')}.` : ' Every open PR.'
const read = await pipeline(
  repos,
  (r) => agent(
    `Read the open pull requests of ${r.slug} (checkout ${r.path}, base ${r.base || 'main'}).${filter} For each PR give: number, title, labels, mergeable (CONFLICTING when the forge says so), how many commits it is behind the base, the head branch and current head SHA, the base branch, the head SHA of the latest check run (a CONFLICTING PR has no pull_request run: use an empty string), the changed file paths, every check with its forge check-run identifier as checkId when available, its OS (when the name shows one), state, and for a cancelled check its age in hours, a saved log path or run URL for each failure, for each failing check the cause the run or job records when it did not run for a reason outside the code (runner outage, billing, quota; empty when none is recorded), whether each check is required by branch protection, whether it is a dependency bump (dependabot or renovate) with its bump size (patch, minor, major, none) and whether the bump changes a data or file format. Report what the forge shows; do not judge. ${RULES}`,
    { label: `facts:${r.slug}`, phase: 'Facts', schema: FACTS, agentType: 'doctrine:explorer', model: modelFor('economy'), effort: 'low' }
  )
)

const prs = []
repos.forEach((r, i) => {
  for (const p of read[i]?.prs || []) {
    if (only.length && !only.some((o) => (!o.repo || o.repo === r.slug) && o.n === p.n)) continue
    prs.push({ repo: r.slug, slug: r.slug, path: r.path, ...p })
  }
  if (!read[i]) unverified.push(`${r.slug}: the facts explorer failed; no PR of it was swept`)
})

// Code decides which failures need triage: a macOS cancellation older than the threshold is infra by rule; a
// CONFLICTING PR has no run and is never triaged; the rest of the failures go to triage-ci in one call.
const isMac = (c) => /mac|darwin/i.test(c.os || c.name || '')
const isOldMacCancel = (c) => c.state === 'cancelled' && isMac(c) && (c.ageHours || 0) > MACOS_HOURS
const failing = []
for (const p of prs) {
  p.fresh = p.lastRunHeadSha === p.headSha
  if (p.mergeable === 'CONFLICTING' || !p.fresh) continue
  for (const c of p.checks) {
    if (c.state === 'failure' || (c.state === 'cancelled' && !isOldMacCancel(c))) failing.push({ pr: p, check: c })
  }
}

// Keep each record scoped to one repository, PR and check-run head.
const keyOf = (p) => `${p.slug}#${p.n}`
const checkKey = (pr, check) => JSON.stringify([keyOf(pr), typeof check.checkId === 'string' && check.checkId.trim()
  ? check.checkId : [check.name, check.os || '', check.url || check.logPath || '']])
// Records under keys that differ only in case are one pull request: a doubtful merge-evidence record wins, and any
// other field counts only where they all agree.
const observed = (p) => {
  const found = Object.entries(a.triageRecords || {}).filter(([key]) => lower(key) === lower(keyOf(p))).map(([, record]) => record)
  if (found.length < 2) return found[0]
  const same = (field) => new Set(found.map((r) => JSON.stringify(r?.[field]))).size === 1 ? found[0]?.[field] : undefined
  const doubt = found.find((r) => r?.localProof != null && r.localProof.ordinary !== true)
  return { ...Object.fromEntries(['owners', 'classifications', 'review', 'dependencyReview'].map((f) => [f, same(f)])),
    localProof: doubt ? doubt.localProof : same('localProof') }
}
const sha = (value) => typeof value === 'string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i.test(value)
phase('Classify')
let triage = null
if (failing.length) {
  const options = new Map()
  for (const { pr, check } of failing) {
    const key = keyOf(pr)
    if (!options.has(key)) {
      const prior = observed(pr)
      options.set(key, {
        repo: pr.slug, pr: String(pr.n), head: pr.headSha, headBranch: pr.headBranch,
        base: allRepos.find((repo) => repo.slug === pr.slug)?.base,
        ...(prior?.owners ? { owners: prior.owners } : {}),
        ...(prior?.classifications ? { classifications: prior.classifications } : {}),
        ...(prior?.review ? { review: prior.review } : {}),
        checks: [],
      })
    }
    options.get(key).checks.push({ name: check.name, checkId: checkKey(pr, check), os: check.os, logPath: check.logPath, url: check.url })
  }
  const input = { checks: [], pullRequests: [...options.values()], register: a.register,
    tier: TIER <= 1 ? 1 : Math.min(TIER, 2) }
  log(`${failing.length} failing checks on ${options.size} PRs -> one partitioned triage request`)
  try { triage = await workflow('doctrine:triage-ci', input) } catch (error) {
    if (/^(?:unknown workflow\b|workflow not found\b|workflow .+ is not registered$)/i.test(error?.message || '')) {
      try { triage = await workflow('triage-ci', input) } catch { /* Root receives the unverified rows. */ }
    }
    if (!triage) unverified.push(`triage-ci failed; ${failing.length} failing checks unclassified`)
  }
}
const triageHandoffs = (triage?.handoffs || []).map((handoff) => ({
  ...handoff,
  routes: (triage.groups || []).filter((route) =>
    route.repo === handoff.repo && route.pr === handoff.pr && route.head === handoff.head),
}))
const classOf = new Map()
for (const check of triage?.checks || []) {
  if (typeof check.checkId !== 'string') continue
  classOf.set(check.checkId, classOf.has(check.checkId) ? null : check)
}

// Stage 3: route in code.
phase('Route')
const worst = (list) => ['real', 'unknown', 'flake', 'infra'].find((k) => list.includes(k))
// Local act fallback (F9): every failing check ran on the current head, recorded an outside cause, is not required by
// branch protection, and no local act rehearsal of that head failed. Returns the evidence line, or null.
const actRehearsals = a.actRehearsals || []
const actFallback = (p) => {
  const broken = p.checks.filter((c) => c.state === 'failure' || c.state === 'cancelled')
  if (!broken.length || !p.fresh) return null
  if (!broken.every((c) => c.outageCause && c.required === false)) return null
  const rehearsals = actRehearsals.filter((x) => slugOf(x.repo) === p.slug && x.n === p.n && x.head === p.headSha)
  if (rehearsals.some((x) => x.passed !== true)) return null
  const causes = [...new Set(broken.map((c) => c.outageCause))].join(', ')
  const state = rehearsals.length ? `local act rehearsal of ${p.headSha} passed` : `local act rehearsal of ${p.headSha} not yet run`
  return `hosted checks did not run (${causes}); ${state}`
}
// Merge evidence local-proof (skill git-publication): an ordinary pull request into a release train that root has
// verified on this head does not wait for hosted checks. Anything short of that is routed as under hosted-ci.
const TRAIN = /^(?:refs\/heads\/)?release\/.+$/
const proven = (p, secure) => {
  const record = observed(p)?.localProof
  const owners = observed(p)?.owners
  return !secure && allRepos.find((repo) => repo.slug === p.slug)?.mergeEvidence === 'local-proof'
    && TRAIN.test(p.baseBranch || '') && !TRAIN.test(p.headBranch || '')
    && sha(p.headSha) && record?.head === p.headSha
    && record.receiptVerified === true && record.converged === true
    && Boolean(owners?.critic) && record.critic === owners.critic && owners.critic !== owners.implementer
    && !p.checks.some((c) => c.required && c.state !== 'success')
}
const rows = prs.map((p) => {
  const labels = (p.labels || []).map((l) => String(l).toLowerCase())
  const record = observed(p)?.localProof
  // Doubt means security: a merge-evidence record that does not confirm the change ordinary.
  const secure = labels.some((l) => SEC.includes(l)) || (record != null && record.ordinary !== true)
  const out = { repo: p.repo, n: p.n, class: 'green', evidence: '', action: 'merge-train', after: [] }
  if (p.mergeable === 'CONFLICTING') {
    return { ...out, class: 'conflicting', evidence: `CONFLICTING with ${p.behind} commits behind; no pull_request run exists, so no checks were read`, action: 'update-branch' }
  }
  if (!p.fresh && p.checks.some((check) => ['failure', 'cancelled'].includes(check.state))) {
    unverified.push(`${p.repo}#${p.n}: failing run is on a stale head (${p.lastRunHeadSha})`)
    return { ...out, class: 'pending', evidence: 'Waiting for checks on the current head.', action: 'wait' }
  }
  const fallback = actFallback(p)
  if (fallback) return { ...out, class: 'infra', evidence: fallback, action: 'act-fallback' }
  const verdicts = []
  const realCheckIds = []
  const notes = []
  for (const c of p.checks) {
    if (isOldMacCancel(c)) { verdicts.push('infra'); notes.push(`${c.name}: macOS cancellation ${c.ageHours}h old (infra by rule)`); continue }
    if (c.state !== 'failure' && c.state !== 'cancelled') continue
    const t = classOf.get(checkKey(p, c))
    const show = c.os ? `${c.name} (${c.os})` : c.name
    if (!t || t.repo !== p.slug || t.pr !== String(p.n) || t.head !== p.headSha) { verdicts.push('unknown'); notes.push(`${show}: no triage result`); unverified.push(`${p.repo}#${p.n} ${show}: not triaged`); continue }
    verdicts.push(t.class)
    if (t.class === 'real') realCheckIds.push(t.checkId)
    notes.push(`${show}: ${t.class} (${t.signature || t.cause || ''})`)
  }
  const bad = worst(verdicts)
  if (bad) {
    const train = TRAIN.test(p.headBranch || '')
    if (bad === 'real' && !p.headBranch?.trim()) {
      unverified.push(`${p.repo}#${p.n}: confirm the PR head branch before routing a CI fix`)
      return { ...out, class: bad, evidence: notes.join('; '), action: 'park' }
    }
    if (bad === 'real' && train) {
      const reviewedRoutes = (triage?.groups || []).filter((group) =>
        group.repo === p.slug && group.pr === String(p.n) && group.head === p.headSha
        && group.class === 'real' && group.route?.action === 'resume-train-fixer'
        && group.route.role === 'train-implementer' && group.route.owner
        && Array.isArray(group.checkIds) && group.checkIds.length === realCheckIds.length && realCheckIds.every((id) => group.checkIds.includes(id)))
      const authorized = !verdicts.includes('unknown') && reviewedRoutes.length === 1
      if (!authorized) unverified.push(`${p.repo}#${p.n}: train CI needs an authorized aggregate fix route`)
      return { ...out, class: bad, evidence: notes.join('; '), action: authorized ? 'resume-train-fixer' : 'park' }
    }
    const action = bad === 'real' ? 'fix-round' : bad === 'unknown' ? 'park' : 'rerun'
    return { ...out, class: bad, evidence: notes.join('; '), action }
  }
  if (proven(p, secure)) return { ...out, class: 'proof', evidence: `local-proof receipt verified and critic converged on ${p.headSha}; hosted checks not waited for`, action: 'merge-local-proof' }
  if (p.checks.some((c) => c.state === 'pending')) return { ...out, class: 'pending', evidence: 'checks still running', action: 'wait' }
  if (!p.fresh) {
    unverified.push(`${p.repo}#${p.n}: green is on a stale head (run head ${p.lastRunHeadSha || 'none'}, current ${p.headSha})`)
    return { ...out, class: 'stale-green', evidence: `latest run is on ${p.lastRunHeadSha || 'no head'}, current head is ${p.headSha}; green is not verified`, action: 'wait' }
  }
  if (!p.checks.length) {
    unverified.push(`${p.repo}#${p.n}: no checks reported`)
    return { ...out, class: 'pending', evidence: 'no checks reported', action: 'wait' }
  }
  return { ...out, evidence: `all ${p.checks.length} checks green on the current head`, action: secure ? 'hand-merge-security' : 'merge-train' }
})
const rowOf = new Map(rows.map((r) => [`${r.repo}#${r.n}`, r]))

// Apply a recorded critic verdict only to this exact dependency PR revision.
const ownerDecisions = []
const closeCandidates = []
if (MODE === 'deps') {
  for (const p of prs.filter((item) => item.dependency)) {
    const row = rowOf.get(`${p.repo}#${p.n}`)
    const observation = observed(p)
    const critic = observation?.owners?.critic
    const v = observation?.dependencyReview
    if (p.bump === 'major' && p.dataFormat) ownerDecisions.push(`${p.repo}#${p.n}: major bump that changes a data format; confirm before merging`)
    const finalDecision = v?.verdict === 'close' || v?.verdict === 'merge'
    if (!sha(p.headSha) || !critic || v?.critic !== critic || v.head !== p.headSha
      || !Object.hasOwn(ACTION_OF, v.verdict) || (TIER >= 3 && finalDecision && v.rootConfirmed !== true)) {
      unverified.push(`${p.repo}#${p.n}: no current dependency verdict from the recorded critic`)
      if (['merge-train', 'merge-local-proof'].includes(row.action)) row.action = 'park'
      triageHandoffs.push({
        action: 'review-dependency', repo: p.slug, pr: String(p.n), head: p.headSha,
        headBranch: p.headBranch || null, critic: critic || null, bump: p.bump,
        dataFormat: p.dataFormat, files: p.files, requirements: ['read the release notes', 'review compatibility on this head',
          ...(TIER >= 3 ? ['root checks evidence before a close or merge verdict'] : [])],
      })
      continue
    }
    if (row.class === 'conflicting' || row.action === 'hand-merge-security') continue
    if (v.verdict === 'close') {
      row.action = 'close'
      closeCandidates.push({ repo: p.repo, n: p.n, reason: v.reason })
    } else if (row.action === 'merge-train' || (row.action === 'merge-local-proof' && v.verdict !== 'merge')) {
      row.action = ACTION_OF[v.verdict]
    }
    row.evidence += ` | bump verdict ${v.verdict}: ${v.reason}`
  }
}

// A record root made for a pull request that was not listed here is said, not dropped.
const swept = new Set(prs.map((p) => lower(keyOf(p))))
const recorded = [...Object.keys(a.triageRecords || {}), ...actRehearsals.map((x) => `${slugOf(x.repo)}#${x.n}`)]
for (const key of new Set(recorded)) if (!swept.has(lower(key))) unverified.push(`${key}: recorded, but matches no listed pull request`)

// Order: PRs that touch the same file merge one after the other, lowest number first.
const fileOwners = new Map()
for (const p of prs) for (const f of p.files || []) {
  const k = `${p.repo}\u0000${f}`
  fileOwners.set(k, [...(fileOwners.get(k) || []), p.n])
}
for (const p of prs) {
  const row = rowOf.get(`${p.repo}#${p.n}`)
  const before = new Set()
  for (const f of p.files || []) for (const n of fileOwners.get(`${p.repo}\u0000${f}`) || []) if (n < p.n) before.add(n)
  row.after = [...before].sort((x, y) => x - y)
}
const parent = new Map(rows.map((r) => [`${r.repo}#${r.n}`, `${r.repo}#${r.n}`]))
const find = (k) => (parent.get(k) === k ? k : (parent.set(k, find(parent.get(k))), parent.get(k)))
for (const r of rows) for (const n of r.after) parent.set(find(`${r.repo}#${r.n}`), find(`${r.repo}#${n}`))
const groups = new Map()
for (const r of rows) groups.set(find(`${r.repo}#${r.n}`), [...(groups.get(find(`${r.repo}#${r.n}`)) || []), { repo: r.repo, n: r.n }])
const chains = [...groups.values()].filter((g) => g.length > 1).map((g) => g.sort((x, y) => x.n - y.n))

return {
  prs: rows,
  chains,
  closeCandidates,
  ownerDecisions: [...new Set(ownerDecisions)],
  unverified: [...new Set(unverified)],
  triageHandoffs,
  verified: TIER > 1 && unverified.length === 0,
  pushed: false,
}

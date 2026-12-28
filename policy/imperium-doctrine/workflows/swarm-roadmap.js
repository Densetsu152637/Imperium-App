export const meta = {
  name: 'swarm-roadmap',
  description: 'Doctrine roadmap swarm: read the plan node table, compute the ready set, run implement-node per ready node with a clear write scope, re-plan as nodes finish; each implementer opens its own draft PR, nothing is marked ready or merged',
  whenToUse: 'Work a dependency-graph plan or roadmap: deliver every node that is ready now, as reviewed commits on draft PRs for root to mark ready and merge.',
  phases: [
    { title: 'Plan', detail: 'one explorer reads the node table; the ready set is computed in code' },
    { title: 'Deliver', detail: 'implement-node per ready node whose write scope is clear' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

// doctrine:reply-schemas:begin
const kindOf = (value) => {
  if (Array.isArray(value)) return 'array'
  if (typeof value === 'number' && Number.isNaN(value)) return 'NaN'
  return typeof value
}
const matches = (type, value) => {
  switch (type) {
    case 'object': return typeof value === 'object' && value !== null && !Array.isArray(value)
    case 'array': return Array.isArray(value)
    case 'string': return typeof value === 'string'
    case 'boolean': return typeof value === 'boolean'
    case 'number': return typeof value === 'number' && Number.isFinite(value)
    case 'integer': return Number.isInteger(value)
    default: return false
  }
}
function checkValue(schema, value, path, strict) {
  if (strict && Object.keys(schema).length === 0) return []
  if (schema.enum !== undefined) {
    return schema.enum.some((e) => e === value) ? [] : [`${path}: ${JSON.stringify(value)} is not one of ${JSON.stringify(schema.enum)}`]
  }
  const types = Array.isArray(schema.type) ? schema.type : [schema.type]
  if (value === null) return types.includes('null') ? [] : [`${path}: null is not allowed`]
  const type = types.find((t) => t !== 'null' && matches(t, value))
  if (!type) return [`${path}: expected ${types.join(' or ')}, got ${kindOf(value)}`]
  const out = []
  if (type === 'object') {
    if (strict && schema.additionalProperties === false) {
      for (const name of Object.keys(value)) {
        if (!Object.hasOwn(schema.properties ?? {}, name)) out.push(`${path}.${name}: unknown property`)
      }
    }
    for (const name of schema.required ?? []) {
      if (value[name] === undefined) out.push(`${path}.${name}: required`)
    }
    for (const [name, sub] of Object.entries(schema.properties ?? {})) {
      if (value[name] !== undefined) out.push(...checkValue(sub, value[name], `${path}.${name}`, strict))
    }
  }
  if (type === 'array' && schema.items !== undefined) {
    value.forEach((item, i) => out.push(...checkValue(schema.items, item, `${path}[${i}]`, strict)))
  }
  return out
}
const STRICT_REPLIES = {
  Nodes: {"type":"object","properties":{"nodes":{"type":"array","items":{"type":"object","properties":{"acceptance":{"type":"array","items":{"type":"string"}},"brief":{"type":"string"},"deps":{"type":"array","items":{"type":"string"}},"gate":{"type":"string"},"gated":{"type":"boolean"},"id":{"type":"string"},"paths":{"type":"array","items":{"type":"string"}},"repo":{"type":"string"},"root":{"type":"string"},"status":{"type":"string"},"title":{"type":"string"}},"required":["acceptance","brief","deps","gated","id","repo","status","title"],"additionalProperties":false}}},"required":["nodes"],"additionalProperties":false},
  ChildReport: {"type":"object","properties":{"acceptance":{"type":"array","items":{"type":"object","properties":{"check":{"type":"string"},"pass":{"type":"boolean"}},"required":["check","pass"],"additionalProperties":false}},"branch":{"type":"string"},"commit":{"type":"string"},"fixedUnreviewed":{"type":"boolean"},"handoff":{},"id":{"type":"string"},"open":{"type":"array","items":{}},"pr":{"type":"string"},"pushed":{"type":"boolean"},"rounds":{"type":"array","items":{}},"status":{"type":"string"},"worktree":{"type":"string"}},"required":["acceptance","fixedUnreviewed","status"],"additionalProperties":false},
}
// doctrine:reply-schemas:end
const strictReplies = args?.replyFormat === 'ratio-strict-v1'
const replySchema = (legacy, report) => strictReplies ? STRICT_REPLIES[report] : legacy

/*
 * Imperium Doctrine built-in workflow: swarm-roadmap. Swarm size = the ready set: nodes that are pending, have every
 * Class: feature swarm (needs its trigger word). Nesting: composite, one child type (implement-node); never itself a child.
 * input done, are not gated and have written acceptance checks; never a blocked node. Launch independent write
 * scopes within explicit owner concurrency limits and the selected workflow scope.
 * builds and tests inside each node take hardware lock leases. As a node converges the ready set is recomputed (a
 * dynamic wave, not one blast). A dependency counts as done only when merged, unless `stack` lets a dependent start
 * on the branch of a single converged input. Each node's implementer pushes its own feature branch and opens a draft PR (see implement-node); root marks ready, runs Auto-fix and merges.
 *
 * args (object; a string is read as the plan path):
 *   plan        string     absolute path of the plan document with the node table (optional when `nodes` is given)
 *   nodes       [{ id, title, repo, root, status, deps, paths, gated, acceptance, brief }]   optional: skip the Plan read
 *   repoKeys    { name: stable owner/repository identifier }   optional map for writer-cap enforcement
 *   repos       { name: absolute checkout path }    optional map from the table's repo names to checkouts
 *   writers     { name: n, default: n }             explicit owner concurrency limits by repo, with an optional default
 *   maxWriters  number     optional explicit owner concurrency limit across repos
 *   tier        number     optional intensity 1-3 (default 2): tier 1 delivers 1 node in at most 3 agents; tier 3 gives each node 5 critic rounds
 *   only        [string]   optional node ids to restrict dispatch to (the whole table still decides readiness)
 *   stack       boolean    optional: start a dependent on its single converged input's branch (default false)
 *   handoffOnly boolean    optional prepare each node for root to bind its PR workers
 *   assignments { ... }    optional per-node root records with owners and completion
 *   noBuilds    boolean    optional: the machine is CPU-bound; nodes skip builds and rely on CI
 *   model       string     optional model for each node's implementer, fixer and documenter, passed to implement-node
 *                          (default "economy" there: an omitted model would inherit root's)
 *   criticModel string     optional model for each node's critic (default "economy"; raise it for security nodes)
 *   base        string     optional base ref (default "origin/main")
 *   implementNode string | { scriptPath }   optional child workflow (default: name 'doctrine:implement-node', then
 *                          'implement-node'; that name resolution is untested on a live host)
 *
 * returns {
 *   size: { ready, dispatched, cap }, delivered: [implement-node result], failed: [id],
 *   readyAfterMerge: [id], blocked: [{ id, reason }], skippedByCap: [id],
 *   error: string (set only on the early return when the plan read failed),
 * }
 */

const a = typeof args === 'string' ? { plan: args } : (args || {})
const TIER = a.tier || 2
const base = a.base || 'origin/main'
const writers = a.writers || {}
// Repository names are compared without case. Entries that differ only in case: the lowest writer cap wins, and a
// checkout or key counts only where they agree.
const low = (value) => String(value).toLowerCase()
const named = (map, repo) => Object.entries(map || {}).filter(([key]) => low(key) === low(repo)).map(([, value]) => value)
const one = (map, repo) => (new Set(named(map, repo)).size === 1 ? named(map, repo)[0] : undefined)
const maxWriters = a.maxWriters ?? Infinity
const totalCap = TIER <= 1 ? 1 : Infinity

const NODES = {
  type: 'object',
  properties: {
    nodes: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          id: { type: 'string' }, title: { type: 'string' }, repo: { type: 'string' },
          status: { type: 'string', enum: ['done', 'in-progress', 'pending', 'blocked'] },
          deps: { type: 'array', items: { type: 'string' } },
          paths: { type: 'array', items: { type: 'string' } }, gated: { type: 'boolean' }, gate: { type: 'string' },
          acceptance: { type: 'array', items: { type: 'string' } }, brief: { type: 'string' },
        },
        required: ['id', 'title', 'repo', 'status', 'deps', 'gated', 'gate', 'acceptance', 'brief'],
      },
    },
  },
  required: ['nodes'],
}

phase('Plan')
let nodes = a.nodes
if (!nodes) {
  const read = await agent(
    `Read the plan document ${a.plan} (read-only; edit, commit and push nothing) and return every node of its node table: id, title, repo, status (done = merged; in-progress = has an owner, branch or open PR; pending = not started; blocked = marked blocked), its dependency ids, whether it is gated (needs an owner decision, review or external event first) with the gate, its boolean acceptance checks exactly as written (empty if none are written), exact repository-relative owned paths (empty if unspecified or broad), and a brief with the goal and scope.`,
    { label: 'plan', phase: 'Plan', schema: replySchema(NODES, 'Nodes'), agentType: 'doctrine:explorer', model: TIERS.economy }
  )
  if (!read) return { size: { ready: 0, dispatched: 0, cap: 0 }, delivered: [], failed: [], readyAfterMerge: [], blocked: [], skippedByCap: [], error: 'plan read failed' }
  nodes = read.nodes
}

const byId = Object.fromEntries(nodes.map((n) => [n.id, n]))
const state = Object.fromEntries(nodes.map((n) => [n.id, n.status]))
const branches = {}
const normalizeCheckout = (path) => {
  if (typeof path !== 'string' || !path) return ''
  const slashed = path.replace(/\\/g, '/')
  const windows = /^[a-z]:\//i.test(slashed) || slashed.startsWith('//')
  return (windows ? slashed.toLowerCase() : path).replace(/\/+$/, '') || '/'
}
const mappedCheckouts = (repo) => named(a.repos, repo)
const checkoutPaths = (node) => {
  const choices = mappedCheckouts(node.repo)
  return choices.length ? choices : [node.root]
}
const checkoutFor = (node) => {
  const paths = checkoutPaths(node)
  return new Set(paths.map(normalizeCheckout)).size === 1 ? paths[0] : undefined
}
const branchFor = (node) => 'node/' + low(node.id).replace(/[^a-z0-9]+/g, '-')
const repoIdentity = (node) => low(one(a.repoKeys, node.repo) ?? node.repo)
const checkoutIdentities = (node) => checkoutPaths(node).map(normalizeCheckout).filter(Boolean)
const sharesIdentity = (left, right) => low(left.repo) === low(right.repo) || repoIdentity(left) === repoIdentity(right) ||
  checkoutIdentities(left).some((root) => checkoutIdentities(right).includes(root))
const aliasRows = [...new Set(Object.keys(a.repos ?? {}).concat(Object.keys(a.repoKeys ?? {})))].map((repo) => ({ repo }))
let repositoryGroups = []
for (const row of [...nodes, ...aliasRows]) {
  const matches = repositoryGroups.filter((group) => group.some((entry) => sharesIdentity(row, entry)))
  repositoryGroups = repositoryGroups.filter((group) => !matches.includes(group)).concat([[row, ...matches.flat()]])
}
const repositoryGroup = new Map(repositoryGroups.flatMap((group) => group.map((row) => [row, group])))
const sameRepo = (left, right) => repositoryGroup.get(left) === repositoryGroup.get(right)
const capFor = (node) => {
  const limits = repositoryGroup.get(node).flatMap(({ repo }) => named(writers, repo))
  return limits.length ? Math.min(...limits) : writers.default ?? Infinity
}
const pathScopes = (node) => {
  const paths = node.paths ?? []
  const canonical = Array.isArray(paths) && paths.length && paths.every((path) => typeof path === 'string' &&
    path.split('/').every((part) => /^[a-z\d._-]+$/i.test(part) && !['.', '..'].includes(part) && !part.endsWith('.')))
  return canonical ? paths.map(low) : ['.']
}
const conflict = (left, right) => sameRepo(left, right) && pathScopes(left).some((path) =>
  pathScopes(right).some((other) => path === '.' || other === '.' || path === other ||
    path.startsWith(other + '/') || other.startsWith(path + '/')))
const blockReason = (n) => {
  if (n.gated) return `gated: ${n.gate || 'decision pending'}`
  if (!n.acceptance.length) return 'no acceptance checks written'
  if (nodes.some((other) => other !== n && sameRepo(n, other) && branchFor(n) === branchFor(other))) {
    return 'branch name conflicts with another node'
  }
  const missing = n.deps.filter((d) => !byId[d])
  if (missing.length) return `unknown deps ${missing.join(', ')}`
  const roots = new Set(nodes.filter((m) => low(m.repo) === low(n.repo) && m.root).map((m) => normalizeCheckout(m.root)))
  const mapped = new Set(mappedCheckouts(n.repo).map(normalizeCheckout))
  if (roots.size > 1 || mapped.size > 1 || mapped.has('')) return `repo "${n.repo}" names more than one checkout; use owner/name`
  return null
}
// Ready: pending, not gated, acceptance written, every input done (or, with stack, at most one converged-in-run input).
const readyBase = (n) => {
  if (state[n.id] !== 'pending' || blockReason(n) || (a.only && !a.only.includes(n.id))) return null
  const open = n.deps.filter((d) => state[d] !== 'done')
  if (!open.length) return base
  if (a.stack && open.length === 1 && state[open[0]] === 'converged') return branches[open[0]]
  return null
}

const blocked = nodes.filter((n) => n.status === 'pending' && blockReason(n)).map((n) => ({ id: n.id, reason: blockReason(n) }))
const initial = nodes.filter((n) => readyBase(n))
const repos = [...new Set(initial.map((n) => low(n.repo)))]
const reserved = nodes.filter((node) => node.status === 'in-progress')
const initialWave = []
for (const node of initial) {
  if (initialWave.length >= Math.min(totalCap, maxWriters)) break
  if (initialWave.filter((other) => sameRepo(node, other)).length >= capFor(node)) continue
  if ([...reserved, ...initialWave].some((other) => conflict(node, other))) continue
  initialWave.push(node)
}
const cap = initialWave.length
log(`tier ${TIER}: ${initial.length} ready node(s) across ${repos.length} repo(s) -> up to ${cap} concurrent implement-node run(s); ${blocked.length} blocked, ${nodes.filter((n) => n.status === 'pending' && !blockReason(n) && !readyBase(n)).length} waiting on inputs`)

// Tier 1 caps the whole run at 3 agents: the plan read (when no `nodes` were given) counts against implement-node's
// agent budget.
const planAgents = a.nodes ? 0 : 1
const provesConvergence = (receipt, node) =>
  !receipt.fixedUnreviewed && !!receipt.commit?.trim() && receipt.branch === branchFor(node) &&
  (receipt.open?.length ?? 0) === 0 && receipt.acceptance.every(({ pass }) => pass === true) &&
  node.acceptance.every((check) => receipt.acceptance.some((item) => item.check === check && item.pass === true))

// The child workflow's registered name is unverified on a live host: `doctrine:implement-node` is tried first, then
// the bare name only on a name-resolution error (logged). `implementNode` (a name or { scriptPath }) overrides both.
const deliverNode = !strictReplies ? workflow : async (name, input) => {
  const reply = workflow(name, input)
  const schema = STRICT_REPLIES.ChildReport
  if (typeof observeChildReply === 'function') observeChildReply(reply, schema)
  const receipt = await reply
  const problems = checkValue(schema, receipt, '$', true)
  if (problems.length) throw new Error('Invalid strict child receipt: ' + problems.join(', '))
  return receipt
}
const runNode = async (n, from) => {
  const assignment = a.assignments?.[n.id]
  const input = {
    id: n.id,
    brief: pathScopes(n)[0] === '.' ? n.brief :
      n.brief + '\nOwned write paths: ' + n.paths.join(', ') + '. Return to root before writing outside them.',
    acceptance: n.acceptance, base: from,
    ...(a.handoffOnly ? { handoffOnly: true } : {}),
    ...(assignment?.owners ? { owners: assignment.owners } : {}),
    ...(assignment?.completion ? { completion: assignment.completion } : {}),
    branch: branchFor(n),
    ...(one(a.repoKeys, n.repo) ? { repoKey: one(a.repoKeys, n.repo) } : {}),
    ...(checkoutFor(n) ? { repo: checkoutFor(n) } : {}),
    noBuilds: !!a.noBuilds, tier: TIER,
    ...(a.model ? { model: a.model } : {}), ...(a.criticModel ? { criticModel: a.criticModel } : {}),
    ...(TIER <= 1 ? { agentBudget: 3 - planAgents } : {}),
    ...(strictReplies ? { replyFormat: args.replyFormat, deliveryReceipt: true } : {}),
  }
  if (a.implementNode) return deliverNode(a.implementNode, input)
  try { return await deliverNode('doctrine:implement-node', input) } catch (e) {
    if (!/^(?:unknown workflow\b|workflow not found\b|workflow .+ is not registered$)/i.test(e?.message || '')) throw e
    log(`workflow('doctrine:implement-node') failed (${e?.message || e}); trying 'implement-node'`)
    return deliverNode('implement-node', input)
  }
}

phase('Deliver')
const running = new Map()
const delivered = []
const failed = []
const skippedByCap = []
let dispatched = 0
const busy = (node) => [...running.values()].filter((entry) => sameRepo(node, entry.node)).length
for (;;) {
  for (const n of nodes) {
    const from = readyBase(n)
    if (!from || running.has(n.id)) continue
    if (dispatched >= totalCap) { if (!skippedByCap.includes(n.id)) skippedByCap.push(n.id); continue }
    if (busy(n) >= capFor(n) || running.size >= maxWriters) continue
    if ([...reserved, ...[...running.values()].map(({ node }) => node)].some((other) => conflict(n, other))) continue
    state[n.id] = 'running'
    dispatched++
    log(`dispatch ${n.id} (${n.repo}) from ${from}`)
    running.set(n.id, { node: n, p: runNode(n, from).then((r) => ({ id: n.id, r }), (e) => ({ id: n.id, r: null, e })) })
  }
  if (!running.size) break
  const { id, r: response, e } = await Promise.race([...running.values()].map((x) => x.p))
  running.delete(id)
  // The receipt can signal an open writer even when its reported node ID cannot be trusted.
  const handoff = strictReplies ? response?.handoff != null : Boolean(response?.handoff)
  const open = strictReplies ? !response || response.pushed === true || Boolean(response.pr?.trim()) : Boolean(response?.pr)
  if (open || handoff) reserved.push(byId[id])
  const r = response?.id === id ? response : null
  const converged = r?.status === 'converged' && (!strictReplies || provesConvergence(r, byId[id]))
  if (response && !r) log(`${id}: rejected a child report for a different or missing node id`)
  if (r && handoff && r.status !== 'converged') {
    state[id] = strictReplies ? 'handoff' : r.status
    delivered.push(r)
    log(`${id}: PR work remains with root; its dependents stay blocked`)
  } else if (converged) {
    state[id] = 'converged'
    branches[id] = r.branch
    delivered.push(r)
  } else {
    state[id] = 'failed'
    failed.push(id)
    if (r) delivered.push(r)
    const why = r?.status === 'converged' ? 'convergence proof is incomplete' : r?.status || `error ${e?.message || 'unknown'}`
    log(`${id}: ${why}; its dependents stay blocked`)
  }
}
for (const n of nodes.filter((node) => readyBase(node))) {
  if (reserved.some((other) => conflict(n, other))) blocked.push({ id: n.id, reason: 'overlapping write reservation' })
  else if ((maxWriters === 0 || capFor(n) === 0) && !skippedByCap.includes(n.id)) skippedByCap.push(n.id)
}
if (skippedByCap.length) log(`Ready but limited by the selected tier or owner concurrency: ${skippedByCap.join(', ')}`)

const readyAfterMerge = nodes.filter((n) => state[n.id] === 'pending' && !blocked.some(({ id }) => id === n.id) && !skippedByCap.includes(n.id) && n.deps.every((d) => ['done', 'converged'].includes(state[d]))).map((n) => n.id)
if (readyAfterMerge.length) log(`Ready once root merges the converged inputs: ${readyAfterMerge.join(', ')}`)
return { size: { ready: initial.length, dispatched, cap }, delivered, failed, readyAfterMerge, blocked, skippedByCap }

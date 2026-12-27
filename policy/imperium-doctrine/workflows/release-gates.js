export const meta = {
  name: 'release-gates',
  description: 'Doctrine release gates: before a release, check gates 1 to 4 per package in dependency order (clean branch, CI green on the exact SHA, version and changelog and tag and pins agree, dry-run publish lists the intended files); after a release, check a clean-directory install, a smoke check and a rollback note; never publishes, pushes a tag or authorizes anything',
  whenToUse: 'Check preparation or post-release gates per package, or use mode evidence to compare supplied candidate, approval and read-back records for one destination without granting authority.',
  phases: [
    { title: 'Gates', detail: 'mode pre: one Economy validator per gate and package reports facts, code compares them and decides each row' },
    { title: 'Install', detail: 'mode post: one Economy validator per package installs the released version in a clean directory, runs the smoke check and reports the rollback facts' },
    { title: 'Review', detail: 'a Specialist critic reads only the rows that stayed unverified and names the missing evidence; it never changes a status' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: release-gates. class: procedure (runs without a trigger word under the Doctrine
 * default). nesting: none (no child workflows; never a child under Claude Code, and the Imperium runtime may nest it as
 * a script stage). It is read-only: it never publishes, uploads, tags, pushes, merges, commits or edits a file, and it
 * refuses any command that is not a dry run. Gate 5 (the owner's authorization of the irreversible publish) and the tag
 * push stay with root. Validators report raw facts; code compares versions, tag names, SHAs, check conclusions and file
 * lists and decides every row, so a validator's own verdict is never copied.
 *
 * args (object):
 *   packages     [{ name, repo, version, tag, branch?, dependsOn?, changelog?, pins?, dryRun?, intended?, install?, smoke? }]
 *                  name = unique package name, repo = absolute checkout path, version = the version being released,
 *                  tag = the planned tag name (its digits must equal version), branch = the release branch (when absent, the branch
 *                  the remote HEAD names), dependsOn = [package names] released before this one, changelog = the
 *                  changelog file to read the heading from, pins = [files that name the version, version-pin tests included],
 *                  dryRun = the dry-run publish command (npm publish --dry-run, cargo publish --dry-run, twine check or the
 *                  ecosystem's equivalent; a command that is not a dry run is refused), intended = [paths the dry run must
 *                  list, no more and no fewer], install = the clean-directory install command of mode post,
 *                  smoke = the smoke command of mode post. Use an empty array in evidence mode.
 *   mode         string    optional 'pre' (default), 'post', or 'evidence' (supplied destination facts only)
 *   packet       {}        optional evidence mode input: candidate with minObservedAt, approvals [row with decision],
 *                          readbacks [row with observedAt]. Each row has destination, version, revision, artifactDigest,
 *                          url and copy. Timestamps are canonical UTC ISO strings. Result: hold/match, reasons,
 *                          authorized: false, published: false and pushed: false.
 *   cores        number    optional cores a dry run or an install needs (default 2, 1-64); the lease asks for this, never the host's core count
 *   leaseWaitMin number    optional minutes a validator waits for the lease (default 10, 1-120); a lease refused past it leaves the gate unverified
 *   ceiling      string    optional highest model any stage may use (use a host model name for economy, specialist or frontier; default none)
 *   tier         number    optional intensity 1-3 (default 2): tier 1 is 1 agent, one validator for the first package in dependency order (verified false);
 *                          tier 2 runs one validator per gate and package, then one critic only when a row is unverified; tier 3 is the same as tier 2
 *
 * returns {
 *   mode,
 *   order,       ([name] the packages in dependency order)
 *   rows,        ([{ package, gate, name, status: 'pass' | 'fail' | 'unverified', evidence }] one row per gate 1 to 4 per package in mode pre, gates 6 and 7 in mode post)
 *   packages,    ([{ name, version, tag, ready }] ready = every row of the package passed)
 *   advice,      ([{ package, gate, missing, check }] the critic note for each unverified row)
 *   problems,    ([string] input problems: a duplicate name, a dependency cycle, a package missing a field)
 *   verified,    (true only when every package was checked and every row passed)
 *   remaining,   ([name] packages not checked: left out at tier 1, or after the first failed install in mode post)
 *   published: false,
 *   pushed: false,
 *   authorizes: 'root',
 *   status,      (optional evidence mode comparison, hold or match)
 *   reasons,     (optional evidence mode reason objects, with code and optional source and field)
 *   authorized: false, (optional evidence mode flag, no authorization is granted)
 * }
 */

const a = args || {}
const releaseResult = (mode, details) => ({
  mode, order: [], rows: [], packages: [], advice: [], problems: [], verified: false,
  remaining: [], published: false, pushed: false, authorizes: 'root', ...details,
})
if (a.mode === 'evidence') {
  // A single destination per call. Compare supplied facts without contacting a host or making an approval decision.
  const fields = ['destination', 'version', 'revision', 'artifactDigest', 'url', 'copy']
  // This evidence surface uses HTTPS DNS locators without credentials or fragments.
  // Keep validation independent of host-specific URL globals and compare the original values.
  const validLocator = (value) => {
    if (value !== value.trim()) return false
    const match = /^https:\/\/([^/:?#]+)(?::([1-9][0-9]{0,4}))?([/?][A-Za-z0-9._~!$&'()*+,;=:@/?%-]*)?$/.exec(value)
    if (!match || (match[2] && Number(match[2]) > 65535) || /%(?![a-f0-9]{2})/i.test(match[3] ?? '')) return false
    const labels = match[1].split('.')
    return match[1].length <= 253 && labels.length > 1 && /^[a-z]/i.test(labels.at(-1))
      && labels.every((label) => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(label))
  }
  const validIdentity = (row) => fields.every((key) =>
    typeof row?.[key] === 'string' && row[key].trim() && row[key].length <= (key === 'copy' ? 32768 : 2048))
    && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(row.revision)
    && /^[a-f0-9]{64}$/.test(row.artifactDigest)
    && validLocator(row.url)
  const instant = (value) => {
    if (typeof value !== 'string') return NaN
    const time = Date.parse(value)
    return Number.isFinite(time) && new Date(time).toISOString() === value ? time : NaN
  }
  const result = (reasons) => releaseResult('evidence', {
    status: reasons.length ? 'hold' : 'match', reasons, authorized: false,
  })
  const candidate = a.packet?.candidate
  const minTime = instant(candidate?.minObservedAt)
  if (!validIdentity(candidate) || !Number.isFinite(minTime)) return result([{ code: 'invalid-candidate' }])

  const findRow = (rows, source) => {
    if (!Array.isArray(rows) || rows.length === 0) return { problem: { code: 'missing-evidence', source } }
    if (rows.length !== 1) return { problem: { code: 'ambiguous-evidence', source } }
    const [value] = rows
    if (!validIdentity(value)) return { problem: { code: 'invalid-evidence', source } }
    return { value }
  }
  const compare = (row, source) => fields.filter((field) => row[field] !== candidate[field])
    .map((field) => ({ code: 'mismatch', source, field }))
  const approval = findRow(a.packet.approvals, 'approval')
  const readback = findRow(a.packet.readbacks, 'readback')
  const reasons = [approval.problem, readback.problem].filter(Boolean)

  if (approval.value) {
    reasons.push(...compare(approval.value, 'approval'))
    if (approval.value.decision !== 'approved') {
      reasons.push({ code: approval.value.decision === 'deferred' ? 'approval-deferred' : 'approval-missing-or-denied' })
    }
  }
  if (readback.value) {
    const observed = instant(readback.value.observedAt)
    if (!Number.isFinite(observed) || observed < minTime) reasons.push({ code: 'stale-readback' })
    reasons.push(...compare(readback.value, 'readback'))
  }
  return result(reasons)
}
const TIER = a.tier || 2
const MODE = a.mode === 'post' ? 'post' : 'pre'
const clamp = (n, lo, hi, d) => (Number.isFinite(n) ? Math.min(hi, Math.max(lo, Math.floor(n))) : d)
const CORES = clamp(a.cores, 1, 64, 2)
const WAIT = clamp(a.leaseWaitMin, 1, 120, 10)
const RANK = { [TIERS.economy]: 1, [TIERS.specialist]: 2, [TIERS.frontier]: 3 }
// A ceiling may only lower a stage; haiku is the floor. Validators are Economy, the critic is Specialist.
const model = (stage) => (a.ceiling && RANK[a.ceiling] && RANK[a.ceiling] < RANK[stage] ? a.ceiling : stage)
const VALIDATOR = model(TIERS.economy)
const CRITIC = model(TIERS.specialist)

const RULES = 'Read-only: never run a real publish or upload, never push a branch or a tag, never create or delete a tag, never merge, commit, or edit a tracked file, and never use /hwlock break. Report only what you observed; if you could not observe it, say so in the field instead of guessing.'
const REAL = /\b(publish|upload|push|release)\b/i
const DRY = /--dry-?run(?![=\w-])|--draft(?![=\w-])|^\s*twine check\b/i
// One plain command only: a chain, pipe, redirect, substitution or newline could carry a second, real command.
const CHAINED = /[;&|\n\r`<>]|\$[({]/
// A command passes when it carries a dry-run or draft flag or is a twine check; anything else that reads as a real publish is refused.
const dryOk = (cmd) => typeof cmd === 'string' && cmd.trim() !== '' && !CHAINED.test(cmd) && (!REAL.test(cmd) || DRY.test(cmd))
const installOk = (cmd) => typeof cmd === 'string' && cmd.trim() !== '' && !CHAINED.test(cmd) && !/\b(publish|upload|push)\b/i.test(cmd)

const problems = []
const seen = new Set()
const valid = []
for (const p of a.packages || []) {
  if (!p || !p.name || !p.repo || !p.version || !p.tag) { problems.push(`a package needs name, repo, version and tag: ${JSON.stringify(p && p.name ? p.name : null)}`); continue }
  if (seen.has(p.name)) { problems.push(`duplicate package name "${p.name}"`); continue }
  seen.add(p.name)
  valid.push(p)
}

// Dependencies before their dependents, otherwise in the given order.
const byName = new Map(valid.map((p) => [p.name, p]))
const state = new Map()
const order = []
const visit = (p) => {
  if (state.get(p.name) === 2) return
  if (state.get(p.name) === 1) { problems.push(`dependency cycle through "${p.name}"`); return }
  state.set(p.name, 1)
  for (const d of p.dependsOn || []) { const q = byName.get(d); if (q) visit(q) }
  state.set(p.name, 2)
  order.push(p)
}
valid.forEach(visit)

const out = (details) => releaseResult(MODE, { order: order.map((p) => p.name), problems, ...details })

if (!order.length || problems.some((m) => m.startsWith('dependency cycle'))) {
  log('no checkable packages (valid, unique, acyclic): nothing to run')
  return out({ order: problems.some((m) => m.startsWith('dependency cycle')) ? [] : order.map((p) => p.name), remaining: valid.map((p) => p.name) })
}

const queue = TIER <= 1 ? order.slice(0, 1) : order
const remaining = order.filter((p) => !queue.includes(p)).map((p) => p.name)
const lease = `Before any command that builds, compiles or installs, call hardware_lock with action "acquire", resources ["cpu", "ram", "disk"], amounts {"cpu": ${CORES}, "ram": ${CORES * 2048}}, expectedMinutes ${WAIT * 3}, reason "release-gates"; wait at most ${WAIT} minutes, and when it is refused past that report leaseGranted false and run nothing. Release the lease before you return, also after a failure.`

const row = (p, gate, name, status, evidence) => ({ package: p.name, gate, name, status, evidence })
const miss = (p, gate, name, why) => row(p, gate, name, 'unverified', why)

// --- Gate evaluators: pure functions of the reported facts; code decides, the validator only observes.

const GATE1 = {
  type: 'object',
  properties: { branch: { type: 'string' }, defaultBranch: { type: 'string' }, clean: { type: 'boolean' }, upToDate: { type: 'boolean' }, head: { type: 'string' } },
  required: ['branch', 'clean', 'upToDate', 'head'],
}
const GATE2 = {
  type: 'object',
  properties: { sha: { type: 'string' }, checks: { type: 'array', items: { type: 'object', properties: { name: { type: 'string' }, conclusion: { type: 'string' } }, required: ['name', 'conclusion'] } } },
  required: ['sha', 'checks'],
}
const GATE3 = {
  type: 'object',
  properties: {
    manifestVersion: { type: 'string' },
    changelogVersion: { type: 'string' },
    tagExists: { type: 'boolean' },
    tagCommit: { type: 'string' },
    pins: { type: 'array', items: { type: 'object', properties: { file: { type: 'string' }, version: { type: 'string' } }, required: ['file', 'version'] } },
  },
  required: ['manifestVersion', 'changelogVersion', 'tagExists', 'pins'],
}
const GATE4 = {
  type: 'object',
  properties: { leaseGranted: { type: 'boolean' }, exit: { type: 'number' }, files: { type: 'array', items: { type: 'string' } } },
  required: ['leaseGranted', 'exit', 'files'],
}
const ALL = { type: 'object', properties: { g1: GATE1, g2: GATE2, g3: GATE3, g4: GATE4 }, required: ['g1', 'g2', 'g3', 'g4'] }

const eval1 = (p, r) => {
  if (!r || !r.head) return miss(p, 1, 'clean-branch', 'the validator reported no release commit')
  const want = p.branch || r.defaultBranch
  if (!want) return miss(p, 1, 'clean-branch', 'no release branch given and no default branch reported')
  const bad = []
  if (r.branch !== want) bad.push(`on ${r.branch}, expected ${want}`)
  if (!r.clean) bad.push('the working tree is not clean')
  if (!r.upToDate) bad.push('the branch is not up to date with its remote')
  return bad.length ? row(p, 1, 'clean-branch', 'fail', bad.join('; ')) : row(p, 1, 'clean-branch', 'pass', `${want} at ${r.head}, clean and up to date`)
}

const BADCONC = new Set(['failure', 'cancelled', 'timed_out', 'action_required', 'startup_failure', 'stale'])
const eval2 = (p, r, head) => {
  if (!r || !r.sha) return miss(p, 2, 'ci-green', 'the validator reported no CI evidence for a commit')
  if (!Array.isArray(r.checks) || !r.checks.length) return miss(p, 2, 'ci-green', `no check runs were reported for ${r.sha}`)
  if (!head) return miss(p, 2, 'ci-green', 'the release commit of gate 1 is unknown, so the SHA cannot be matched')
  if (r.sha !== head) return row(p, 2, 'ci-green', 'fail', `CI was read for ${r.sha}, the release commit is ${head}`)
  const bad = r.checks.filter((c) => BADCONC.has(c.conclusion))
  if (bad.length) return row(p, 2, 'ci-green', 'fail', `red or cancelled: ${bad.map((c) => `${c.name} (${c.conclusion})`).join(', ')}`)
  const notGreen = r.checks.filter((c) => c.conclusion !== 'success')
  if (notGreen.length) return miss(p, 2, 'ci-green', `not green yet or skipped: ${notGreen.map((c) => `${c.name} (${c.conclusion})`).join(', ')}`)
  return row(p, 2, 'ci-green', 'pass', `${r.checks.length} checks green on ${r.sha}`)
}

const eval3 = (p, r, head) => {
  if (!r) return miss(p, 3, 'version-changelog-tag', 'the validator reported nothing')
  const bad = []
  if (r.manifestVersion !== p.version) bad.push(`manifest version ${r.manifestVersion || '(none)'} is not ${p.version}`)
  if (r.changelogVersion !== p.version) bad.push(`changelog heading ${r.changelogVersion || '(none)'} is not ${p.version}`)
  if (p.tag.replace(/^[^0-9]*/, '') !== p.version) bad.push(`tag ${p.tag} does not carry ${p.version}`)
  for (const pin of r.pins || []) if (pin.version !== p.version) bad.push(`pin ${pin.file} says ${pin.version}`)
  if (r.tagExists && head && r.tagCommit && r.tagCommit !== head) bad.push(`tag ${p.tag} already exists on ${r.tagCommit}, not the release commit`)
  if (bad.length) return row(p, 3, 'version-changelog-tag', 'fail', bad.join('; '))
  if (!(p.pins || []).length || !(r.pins || []).length) return miss(p, 3, 'version-changelog-tag', 'manifest, changelog and tag agree, but no version pins were checked')
  return row(p, 3, 'version-changelog-tag', 'pass', `manifest, changelog, tag ${p.tag} and ${r.pins.length} pin file(s) agree on ${p.version}`)
}

const eval4 = (p, r) => {
  if (!dryOk(p.dryRun)) return miss(p, 4, 'dry-run', p.dryRun ? 'refused: the given command is not a dry run' : 'no dry-run command was given')
  if (!r) return miss(p, 4, 'dry-run', 'the validator reported nothing')
  if (!r.leaseGranted) return miss(p, 4, 'dry-run', `the lease was refused past ${WAIT} min, nothing ran`)
  if (r.exit !== 0) return row(p, 4, 'dry-run', 'fail', `the dry run exited ${r.exit}`)
  if (!Array.isArray(p.intended) || !p.intended.length) return miss(p, 4, 'dry-run', 'the dry run succeeded, but no intended file list was given to compare')
  const got = new Set(r.files || [])
  const want = new Set(p.intended)
  const extra = [...got].filter((f) => !want.has(f))
  const missing = [...want].filter((f) => !got.has(f))
  if (extra.length || missing.length) return row(p, 4, 'dry-run', 'fail', `${extra.length ? `unintended: ${extra.join(', ')}` : ''}${extra.length && missing.length ? '; ' : ''}${missing.length ? `missing: ${missing.join(', ')}` : ''}`)
  return row(p, 4, 'dry-run', 'pass', `the dry run lists exactly the ${want.size} intended file(s)`)
}

const FACTS = (p) => `Package ${p.name} in ${p.repo}, release ${p.version}, planned tag ${p.tag}${p.branch ? `, release branch ${p.branch}` : ''}.`
const G = {
  1: (p) => `Gate 1. In ${p.repo}: run a fetch, then report the current branch, the repository's default branch, whether the working tree is clean (no tracked or untracked changes), whether the branch equals its remote branch after the fetch (not behind, not ahead), and the full SHA of the head commit.`,
  2: (p) => `Gate 2. For the head commit of ${p.repo} (report its full SHA as sha), list every check run of every workflow on that exact SHA with the gh CLI (read only), with each run's name and conclusion. List every leg of every job and matrix, not a summary; use an empty conclusion for a run still pending.`,
  3: (p) => `Gate 3. In ${p.repo}: read the version from the package manifest (manifestVersion) and the newest release heading of ${p.changelog || 'the changelog file'} (changelogVersion, the version string only). ${(p.pins || []).length ? `Read the version each of these files names: ${p.pins.join(', ')} (pins, one entry per file).` : 'Report pins as an empty list.'} Report whether the tag ${p.tag} already exists locally or on the remote (tagExists) and the full SHA it points to (tagCommit, empty when it does not exist). Do not create or move a tag.`,
  4: (p) => `Gate 4. ${lease} Then, in ${p.repo}, run exactly this command and nothing else: ${p.dryRun}. Report its exit code as exit and the list of files it says it would include as files (one path per entry, as printed). If the command is not allowed to run, set leaseGranted true, exit -1 and files empty.`,
}

const gateRow = {
  1: (p, r) => eval1(p, r),
  2: (p, r, ctx) => eval2(p, r, ctx.head),
  3: (p, r, ctx) => eval3(p, r, ctx.head),
  4: (p, r) => eval4(p, r),
}
const SCHEMA = { 1: GATE1, 2: GATE2, 3: GATE3, 4: GATE4 }

const rows = []
const ready = new Map()
const advice = []
const stillRemaining = [...remaining]
let stopped = false

if (MODE === 'pre') {
  phase('Gates')
  log(`${queue.length} package(s), gates 1 to 4, dependency order (tier ${TIER})${remaining.length ? `; ${remaining.length} left out at tier 1` : ''}`)
  for (const p of queue) {
    const mine = []
    if (TIER <= 1) {
      const all = await agent(
        `${FACTS(p)} Report facts for gates 1 to 4 in one reply, in the fields g1 to g4. ${G[1](p)} ${G[2](p)} ${G[3](p)} ${dryOk(p.dryRun) ? G[4](p) : 'Gate 4: the command given is not a dry run, so run nothing for it; report leaseGranted true, exit -1 and files empty.'} ${RULES}`,
        { label: `gates:${p.name}`, phase: 'Gates', schema: ALL, agentType: 'doctrine:validator', model: VALIDATOR, effort: 'low' }
      )
      const ctx = { head: all && all.g1 ? all.g1.head : '' }
      for (const g of [1, 2, 3, 4]) mine.push(gateRow[g](p, all ? all[`g${g}`] : null, ctx))
    } else {
      const ctx = { head: '' }
      for (const g of [1, 2, 3, 4]) {
        if (g === 4 && !dryOk(p.dryRun)) { mine.push(eval4(p, null)); continue }
        const r = await agent(`${FACTS(p)} ${G[g](p)} ${RULES}`, { label: `gate${g}:${p.name}`, phase: 'Gates', schema: SCHEMA[g], agentType: 'doctrine:validator', model: VALIDATOR, effort: 'low' })
        if (g === 1 && r) ctx.head = r.head || ''
        mine.push(gateRow[g](p, r, ctx))
      }
    }
    rows.push(...mine)
    ready.set(p.name, mine.every((m) => m.status === 'pass'))
  }
} else {
  phase('Install')
  log(`${queue.length} package(s), gates 6 and 7, dependency order (tier ${TIER})${remaining.length ? `; ${remaining.length} left out at tier 1` : ''}`)
  const INSTALL = {
    type: 'object',
    properties: {
      leaseGranted: { type: 'boolean' },
      installExit: { type: 'number' },
      smokeExit: { type: 'number' },
      installedVersion: { type: 'string' },
      withdraw: { type: 'string' },
      irreversible: { type: 'array', items: { type: 'string' } },
    },
    required: ['leaseGranted', 'installExit', 'smokeExit', 'installedVersion', 'withdraw', 'irreversible'],
  }
  for (let i = 0; i < queue.length; i++) {
    const p = queue[i]
    let mine
    if (!installOk(p.install) || typeof p.smoke !== 'string' || !p.smoke.trim()) {
      mine = [miss(p, 6, 'install-smoke', 'no install and smoke command given, or one reads as a publish'), miss(p, 7, 'rollback-note', 'no installed run to base a note on')]
    } else {
      const r = await agent(
        `${FACTS(p)} ${lease} Then, in a new empty temporary directory outside every repository (not the checkout), run exactly this install command: ${p.install}. Report its exit code as installExit and the version that was installed as installedVersion, read from the installed package, not from the command. Then run exactly this smoke command in that directory: ${p.smoke}, and report its exit code as smokeExit. If the install failed, set smokeExit -1 and skip the smoke command. Rollback facts, from the repository's release documentation in ${p.repo} and the registry's documented options: in withdraw give the exact steps or commands to yank, deprecate or supersede this version, and in irreversible list what cannot be undone. Remove the temporary directory afterwards. ${RULES}`,
        { label: `install:${p.name}`, phase: 'Install', schema: INSTALL, agentType: 'doctrine:validator', model: VALIDATOR, effort: 'low' }
      )
      if (!r) mine = [miss(p, 6, 'install-smoke', 'the validator reported nothing'), miss(p, 7, 'rollback-note', 'the validator reported nothing')]
      else {
        const six = !r.leaseGranted ? miss(p, 6, 'install-smoke', `the lease was refused past ${WAIT} min, nothing ran`)
          : r.installExit !== 0 ? row(p, 6, 'install-smoke', 'fail', `the install exited ${r.installExit}`)
          : r.installedVersion !== p.version ? row(p, 6, 'install-smoke', 'fail', `installed ${r.installedVersion || '(none)'}, released ${p.version}`)
          : r.smokeExit !== 0 ? row(p, 6, 'install-smoke', 'fail', `the smoke check exited ${r.smokeExit}`)
          : row(p, 6, 'install-smoke', 'pass', `${p.version} installed in a clean directory and the smoke check exited 0`)
        const seven = r.withdraw && r.withdraw.trim() && (r.irreversible || []).length
          ? row(p, 7, 'rollback-note', 'pass', `withdraw: ${r.withdraw.trim()}; cannot be undone: ${r.irreversible.join('; ')}`)
          : miss(p, 7, 'rollback-note', 'the validator gave no withdrawal steps or no list of what cannot be undone')
        mine = [six, seven]
      }
    }
    rows.push(...mine)
    ready.set(p.name, mine.every((m) => m.status === 'pass'))
    // A package whose install failed stops the chain: its dependents are not checked, because each must be installable before the next.
    if (mine[0].status === 'fail') { stopped = true; stillRemaining.push(...queue.slice(i + 1).map((q) => q.name)); break }
  }
}

const open = rows.filter((r) => r.status === 'unverified')
if (TIER >= 2 && open.length) {
  phase('Review')
  const ADVICE = {
    type: 'object',
    properties: { advice: { type: 'array', items: { type: 'object', properties: { package: { type: 'string' }, gate: { type: 'number' }, missing: { type: 'string' }, check: { type: 'string' } }, required: ['package', 'gate', 'missing', 'check'] } } },
    required: ['advice'],
  }
  const review = await agent(
    `These release-gate rows stayed unverified (a gate could not be shown to pass or fail). For each, name the evidence that is missing and the smallest read-only check root can run to settle it. Do not judge a gate passed or failed, and do not run anything. Rows: ${JSON.stringify(open)}. Answer with one advice entry per row.`,
    { label: 'critic', phase: 'Review', schema: ADVICE, agentType: 'doctrine:critic', model: CRITIC, effort: 'medium' }
  )
  // Keep only advice that names a row that is actually unverified; the critic never changes a status.
  for (const x of (review && review.advice) || []) if (open.some((r) => r.package === x.package && r.gate === x.gate)) advice.push(x)
}

const packages = queue.map((p) => ({ name: p.name, version: p.version, tag: p.tag, ready: ready.get(p.name) === true }))
const allPass = rows.length > 0 && rows.every((r) => r.status === 'pass')
return out({ rows, packages, advice, verified: allPass && !stillRemaining.length && !stopped && !problems.length, remaining: stillRemaining })

export const meta = {
  name: 'inspect-media',
  description: 'Doctrine media inspection: select the artifacts and time ranges, inspect the actual pixels, pages, sound or frames with verified capability, verify fail and unable items with a second inspector, and return verdicts bound to one revision; edits nothing',
  whenToUse: 'Visual QA, listening checks, transcripts or digests of actual images, rendered screens, PDFs, audio or video: get per-item verdicts with locators, coverage and the revision they hold for.',
  phases: [
    { title: 'Select', detail: 'tier 2 and up: one Economy explorer lists the units (pages, screens, time segments with overlap) and the stable revision id' },
    { title: 'Inspect', detail: 'one inspector per batch of units, only for the modalities the host verified; a unit that needs an unverified modality returns unable without an agent' },
    { title: 'Verify', detail: 'a second inspector on fail and unable items (every item at tier 3); a disagreement becomes unable' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: inspect-media. class: procedure. nesting: none (no child workflows). It inspects
 * the actual media and returns verdicts. It never edits, converts or commits media, never pushes, merges, tags or
 * publishes, and never judges a range it did not reach. Root decides the repair: it dispatches the editor, then calls
 * this workflow again on the new revision. The script does not loop, so repair retries (at most 3) stay with root.
 *
 * Capability: a modality counts as verified only when the caller states it from the host's model table (args.capabilities).
 * Nothing is inferred from a model name. A unit that needs an unverified modality is never sent to an inspector.
 * Modalities: image, pdf and screen need vision; audio needs audio; video needs vision and audio unless independently verified trackless for a visual-only review.
 *
 * args (object):
 *   repo          string     optional absolute checkout path (the session's working directory when omitted)
 *   artifacts     [{ path, kind, ranges?, visualOnly? }]   the media to inspect; kind is image, pdf, screen, audio or video; ranges,
 *                                              when given, is a sample of { start, end } (seconds for audio and video,
 *                                              pages for pdf), so coverage is never complete
 *                                              visualOnly: { revision, audioStreamCount, probe } from a complete,
 *                                              independent stream inventory for a visual-only video
 *   acceptance    string     what each item must satisfy, in one or more sentences
 *   revision      string     optional stable id of the media revision (a commit, a content hash or a file version); every
 *                            pass is bound to it, and Select names one when this is omitted
 *   deliverable   string     optional verdict (the default), transcript or digest; transcript puts timestamped transcript
 *                            lines in each item's evidence, digest a short digest per unit
 *   capabilities  { vision, audio }   optional booleans the host's model table verifies for this session (default: none verified)
 *   batch         number     optional units per inspector call for image, pdf and screen units (1 to 12, default 4); audio and video units get one call each.
 *                            batch is a unit count, not sized to resolution or the context window: a caller with large pages or images lowers it
 *   ceiling       string     optional light, balanced or heavy (default heavy): clamps every stage's model; a clamped stage is logged
 *   tier          number     optional intensity 1 to 3 (default 2)
 *
 * Tier 1 is 1 agent: one inspector on the first reachable unit, and no second inspector, so every verdict stays unconfirmed.
 * Tier 2 adds the Select explorer and a second inspector on fail and unable items. Tier 3 verifies every item.
 * Models: Select is Economy; Inspect and Verify are Specialist (the ceiling may clamp them to Economy).
 *
 * returns {
 *   revision,
 *   items: [{ id, verdict: 'pass' | 'fail' | 'unable', locator, severity, evidence, correction }],
 *   coverage: { inspected, notInspected, complete },
 *   transcriptOnly,
 *   verified,
 *   unverified: [string],
 *   pushed: false,
 * }
 *
 * Prose for the return: revision is the one every pass is bound to, or null when none is known. Each item locator names a
 * file and page, or a timestamp in seconds. coverage lists unit ids; complete is true only when nothing was sampled or
 * missed. transcriptOnly is true when a unit needs audio and the host has not verified that capability. verified is true only when every unit was inspected and every fail or unable item was confirmed. unverified
 * lists each thing not confirmed, with its unit or item id, and is empty when verified.
 */

const a = (args && typeof args === 'object' && !Array.isArray(args)) ? args : {}
const clamp = (n, lo, hi, d) => (Number.isFinite(n) ? Math.min(hi, Math.max(lo, Math.floor(n))) : d)
const TIER = clamp(a.tier, 1, 3, 2)
const BATCH = clamp(a.batch, 1, 12, 4)
const DELIVER = ['verdict', 'transcript', 'digest'].includes(a.deliverable) ? a.deliverable : 'verdict'
const CAP = { vision: a.capabilities?.vision === true, audio: a.capabilities?.audio === true }
const NEEDS = { image: ['vision'], pdf: ['vision'], screen: ['vision'], audio: ['audio'], video: ['vision', 'audio'] }
const KINDS = Object.keys(NEEDS)
const TIMED = new Set(['audio', 'video'])
const SEV = ['critical', 'high', 'medium', 'low', 'none']
const LEVEL = { economy: 0, specialist: 1 }
const CEIL = { light: 0, balanced: 1, heavy: 1 }[String(a.ceiling || 'heavy').toLowerCase()] ?? 1
const where = a.repo ? ` The checkout is ${a.repo}.` : ''
const RULES = 'Read-only: do not edit, convert, trim or commit media, and do not push, merge, tag or publish. Inspect the actual pixels, page, sound or frames; a filename, a description or a transcript is not an inspection unless the deliverable is transcript. Never judge a range you did not reach, and never claim full coverage from a sample. A pass covers only the ranges you inspected.'
const unverified = []

/** Model and effort for a stage: the wanted level, clamped to the ceiling (logged when clamped). */
const stage = (name, want, effort) => {
  const r = Math.min(LEVEL[want], CEIL)
  if (r < LEVEL[want]) log(`ceiling ${a.ceiling}: ${name} runs at economy instead of ${want}`)
  return { model: [TIERS.economy, TIERS.specialist][r], effort }
}

const STR = { type: 'string' }
const STRS = { type: 'array', items: STR }
const SELECT = {
  type: 'object',
  properties: {
    revision: { type: ['string', 'null'] },
    units: {
      type: 'array',
      items: {
        type: 'object',
        properties: { path: STR, kind: { type: 'string', enum: KINDS }, range: STR },
        required: ['path', 'kind', 'range'],
      },
    },
    notes: STRS,
  },
  required: ['revision', 'units', 'notes'],
}
const INSPECT = {
  type: 'object',
  properties: {
    items: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          verdict: { type: 'string', enum: ['pass', 'fail', 'unable'] },
          locator: STR,
          severity: { type: 'string', enum: SEV },
          evidence: STR,
          correction: STR,
        },
        required: ['verdict', 'locator', 'severity', 'evidence', 'correction'],
      },
    },
    inspected: STRS,
    notInspected: STRS,
  },
  required: ['items', 'inspected', 'notInspected'],
}
const VERIFY = {
  type: 'object',
  properties: {
    verdicts: {
      type: 'array',
      items: {
        type: 'object',
        properties: { id: STR, verdict: { type: 'string', enum: ['pass', 'fail', 'unable'] }, evidence: STR, locator: STR },
        required: ['id', 'verdict', 'evidence'],
      },
    },
  },
  required: ['verdicts'],
}

const callerArtifacts = Array.isArray(a.artifacts) ? a.artifacts : []
const sampled = callerArtifacts.some((x) => Array.isArray(x?.ranges) && x.ranges.length > 0)
const artifacts = callerArtifacts.filter((x) => typeof x?.path === 'string' && KINDS.includes(x.kind))
const wanted = new Map(artifacts.map((x) => [x.path, x.kind]))
const artifactsByPath = new Map()
for (const artifact of callerArtifacts) {
  if (typeof artifact?.path !== 'string') continue
  artifactsByPath.set(artifact.path, artifactsByPath.has(artifact.path) ? null : artifact)
}

// Match the caller's inventory to this run, never to evidence supplied in an agent reply.
const tracklessProbeFor = (kind, artifact, revision, selectedRevision) => {
  if (kind !== 'video' || artifact?.kind !== kind) return null
  if (typeof revision !== 'string' || !revision.trim() || (selectedRevision && selectedRevision !== revision)) return null
  const proof = artifact.visualOnly
  if (!proof || typeof proof !== 'object' || Array.isArray(proof)) return null
  if (proof.revision !== revision || proof.audioStreamCount !== 0) return null
  return typeof proof.probe === 'string' && proof.probe.trim() ? proof.probe : null
}

/** Units from the caller's artifacts alone: one per requested range, or one whole unit. */
const fromArtifacts = (list) => list.flatMap((x) => {
  const ranges = Array.isArray(x.ranges) && x.ranges.length ? x.ranges : null
  return ranges
    ? ranges.map((r) => ({ path: x.path, kind: x.kind, range: `${r.start ?? ''}-${r.end ?? ''}` }))
    : [{ path: x.path, kind: x.kind, range: 'whole' }]
})

// Select can split whole files. For scoped videos with explicit ranges, dispatch the caller's exact units.
const selectUnits = (selected, exactUnits) => {
  const eligible = selected.filter((u) => wanted.has(u.path) && wanted.get(u.path) === u.kind)
  const reportedRanges = new Map()
  for (const { path, range } of eligible) {
    if (!exactUnits.has(path)) continue
    const ranges = reportedRanges.get(path) ?? []
    ranges.push(range)
    reportedRanges.set(path, ranges)
  }
  for (const [path, ranges] of reportedRanges) {
    const expected = exactUnits.get(path).map((u) => u.range).sort()
    const reported = ranges.sort()
    if (expected.length !== reported.length || expected.some((range, i) => range !== reported[i])) {
      unverified.push(`${path}: Select ranges differed from the requested visual ranges; used the caller's ranges`)
    }
  }

  const replaced = new Set()
  const units = eligible.flatMap((u) => {
    if (!exactUnits.has(u.path)) return [u]
    if (replaced.has(u.path)) return []
    replaced.add(u.path)
    return exactUnits.get(u.path)
  })
  const listed = new Set(eligible.map((u) => u.path))
  for (const x of artifacts) {
    if (listed.has(x.path)) continue
    unverified.push(`${x.path}: not listed by select; inspected from the caller's ranges`)
    units.push(...fromArtifacts([x]))
  }
  return units
}

let sel = null
if (TIER >= 2) {
  phase('Select')
  const selection = artifacts.map(({ path, kind, ranges }) => ({ path, kind, ranges }))
  sel = await agent(
    `List the media units to inspect for these artifacts: ${JSON.stringify(selection)}.${where} For each artifact list its units: one per page or screen; for audio and video one per time segment of at most 300 seconds, each overlapping the next by 10 seconds. Keep each artifact's path and kind exactly as given, and keep exactly the ranges given when any are. Name the stable revision id: a commit id when the media is in the checkout, otherwise a content hash or file version; null when you cannot name one. Read metadata only. ${RULES}`,
    { label: 'select', phase: 'Select', schema: SELECT, agentType: 'doctrine:explorer', ...stage('Select', 'economy', 'low') }
  )
  if (!sel) unverified.push('select returned nothing; units are the caller\'s artifacts')
}
const selectedRevision = sel?.revision ?? null
const revision = (typeof a.revision === 'string' && a.revision) || selectedRevision || null
const probeAt = (path, kind) => tracklessProbeFor(kind, artifactsByPath.get(path), revision, selectedRevision)
const isVisualOnly = (u) => u.tracklessProbe !== null && DELIVER !== 'transcript'
const exactUnits = new Map(artifacts
  .filter(({ path, kind, ranges }) => sel && Array.isArray(ranges) && ranges.length > 0 && isVisualOnly({ tracklessProbe: probeAt(path, kind) }))
  .map((x) => [x.path, fromArtifacts([x])]))
const selectedUnits = sel ? selectUnits(sel.units, exactUnits) : fromArtifacts(artifacts)
const units = selectedUnits.map(({ path, kind, range }, i) => ({
  path, kind, range, id: `u${i + 1}`,
  tracklessProbe: probeAt(path, kind),
}))
if (!units.length) unverified.push('no media units to inspect')
if (!revision) unverified.push('no stable revision id: passes cannot be bound to one revision')

const needs = (u) => isVisualOnly(u) ? NEEDS.image : NEEDS[u.kind]
const missing = (u) => needs(u).filter((m) => !CAP[m])
const blockReason = (u) => {
  if (u.tracklessProbe !== null && DELIVER === 'transcript') return 'the video has no source audio track to transcribe'
  const unmet = missing(u)
  return unmet.length ? `the host has not verified ${unmet.join(' and ')} for ${u.kind} media` : ''
}
const locOf = (u) => `${u.path} ${u.range}`
const visualScope = (u) => `At revision ${JSON.stringify(revision)}, inspect only video frames in ${JSON.stringify(locOf(u))}. Use the exact unit locator ${JSON.stringify(locOf(u))} in each verdict's locator. Put any finer in-range timestamps in evidence. Return unable for any requirement that needs audio and explain that the source contains no audio streams.`
const withInventory = (evidence, probe) => [evidence, probe && `Zero audio streams (independent inventory: ${probe}).`].filter(Boolean).join(' ')

// Items: one per inspector verdict, plus one unable item per unit whose modality is not verified (no agent is sent).
const items = []
let seq = 0
const add = (fields) => { seq++; items.push({ id: `i${seq}`, checked: false, ...fields }) }
const reachable = []
for (const u of units) {
  const correction = blockReason(u)
  if (!correction) { reachable.push(u); continue }
  add({ unit: u.id, verdict: 'unable', locator: locOf(u), severity: 'none', evidence: withInventory('', u.tracklessProbe), correction })
  const reason = u.tracklessProbe !== null && DELIVER === 'transcript' ? correction : `${missing(u).join(' and ')} not verified, so ${u.kind} media was not inspected`
  unverified.push(`${u.id}: ${reason}`)
}

// Tier 1 inspects one unit; the rest of the reachable units are returned unverified.
const queue = TIER <= 1 ? reachable.slice(0, 1) : reachable
for (const u of TIER <= 1 ? reachable.slice(1) : []) unverified.push(`${u.id}: tier 1 inspects one unit; not inspected`)
const stills = queue.filter((u) => !TIMED.has(u.kind))
const batches = []
for (let i = 0; i < stills.length; i += BATCH) batches.push(stills.slice(i, i + BATCH))
for (const u of queue.filter((x) => TIMED.has(x.kind))) batches.push([u])

const inspected = new Set()
const DELIVERABLE = DELIVER === 'transcript'
  ? ' Put the transcript lines with source timestamps in evidence.'
  : DELIVER === 'digest' ? ' Put a short digest of each unit in evidence.' : ''
// The timed batch is a singleton. Record its trusted scope separately from the agent's returned locators.
const inspectBatches = batches.map((batch) => ({ batch, visual: batch.find(isVisualOnly) }))
const scopedInspect = (visual) => visual
  ? ` ${visualScope(visual)} If reached, put ${JSON.stringify(locOf(visual))} in inspected.`
  : ''
phase('Inspect')
const found = await parallel(inspectBatches.map(({ batch, visual }, i) => () => agent(
  `Inspect these media units against the acceptance, one item per unit and one per defect: ${batch.map((u) => `${u.id} ${locOf(u)} (${u.kind})`).join('; ')}. Acceptance: ${a.acceptance}. Deliverable: ${DELIVER}.${DELIVERABLE}${where} For each item give verdict pass, fail or unable, a locator (file and page, or a timestamp in seconds), severity, evidence and, for a fail, the smallest correction. List in inspected the ranges you reached and in notInspected the ones you could not reach.${scopedInspect(visual)} ${RULES}`,
  { label: `inspect:${i + 1}`, phase: 'Inspect', schema: INSPECT, agentType: 'doctrine:inspector', ...stage('Inspect', 'specialist', 'medium') }
)))
inspectBatches.forEach(({ batch, visual }, i) => {
  const r = found[i]
  const ids = batch.map((u) => u.id).join('+')
  if (!r) { unverified.push(`${ids}: the inspector returned nothing`); return }
  // A batch that names ranges it did not reach is not inspected as a whole: its units stay out of coverage.
  const visualLocator = visual ? locOf(visual) : null
  const visualCoverage = !visual || (
    Array.isArray(r.inspected) && r.inspected.length === 1 && r.inspected[0] === visualLocator && !r.notInspected.length
  )
  if (!r.notInspected.length && visualCoverage) for (const u of batch) inspected.add(u.id)
  for (const s of r.notInspected) unverified.push(`${ids}: not reached: ${s}`)
  const coverageReason = 'the inspector did not confirm reaching the requested visual unit'
  if (!visualCoverage) unverified.push(`${ids}: ${coverageReason}`)
  if (!r.items.length) unverified.push(`${ids}: the inspector gave no verdict`)
  for (const it of r.items) {
    const wrongScope = visual && it.locator !== visualLocator
    const scopeReason = 'the inspector verdict locator did not match the requested visual unit'
    if (wrongScope) unverified.push(`${ids}: ${scopeReason}`)
    const unconfirmedPass = it.verdict === 'pass' && !visualCoverage
    const verdict = wrongScope || unconfirmedPass ? 'unable' : it.verdict
    const correction = it.verdict === 'pass' ? '' : it.correction
    add({
      unit: ids, visual, verdict, locator: visualLocator ?? it.locator,
      severity: wrongScope || it.verdict === 'pass' ? 'none' : it.severity,
      evidence: withInventory(wrongScope ? '' : it.evidence, visual?.tracklessProbe),
      correction: wrongScope ? scopeReason : unconfirmedPass ? coverageReason : correction,
      checked: true,
    })
  }
})

// Verify: tier 2 checks fail and unable items; tier 3 checks every checked item. Tier 1 verifies nothing.
const pool = TIER <= 1 ? [] : items.filter((it) => it.checked && (TIER >= 3 || it.verdict !== 'pass'))
if (TIER <= 1 && items.some((it) => it.checked)) unverified.push('tier 1 has no second inspector; verdicts are unconfirmed')
const vbatches = []
for (let i = 0; i < pool.length; i += BATCH) vbatches.push(pool.slice(i, i + BATCH))
if (vbatches.length) phase('Verify')
const vfound = await parallel(vbatches.map((b, k) => () => agent(
  `Second inspector (read-only) for media verdicts. For each item, go to its locator and inspect it yourself, then give your own verdict pass, fail or unable with brief evidence. Return exactly one verdict row for each assigned item ID. For scoped items, repeat the supplied locator exactly. Do not look for the first verdict; you are not given one. Acceptance: ${a.acceptance}.${where} Items: ${JSON.stringify(b.map((it) => ({ id: it.id, locator: it.locator, visualScope: it.visual ? visualScope(it.visual) : undefined })))}. ${RULES}`,
  { label: `verify:${k + 1}`, phase: 'Verify', schema: VERIFY, agentType: 'doctrine:inspector', ...stage('Verify', 'specialist', 'medium') }
)))
vbatches.forEach((b, k) => {
  const r = vfound[k]
  if (!r) {
    unverified.push(`${b.map((it) => it.id).join(', ')}: the second inspector returned nothing`)
    for (const it of b.filter((it) => it.visual)) {
      it.verdict = 'unable'
      it.correction = 'the second inspector returned no scoped verdict'
    }
    return
  }
  // Keep duplicate IDs visible before matching a scoped verdict to its locator.
  const repliesById = new Map()
  const repeatedIds = new Set()
  for (const reply of r.verdicts) {
    if (repliesById.has(reply.id)) repeatedIds.add(reply.id)
    repliesById.set(reply.id, reply)
  }
  for (const it of b) {
    if (it.visual && repeatedIds.has(it.id)) {
      it.verdict = 'unable'
      it.correction = 'the second inspector returned multiple verdicts for the scoped item'
      unverified.push(`${it.id}: ${it.correction}`)
      continue
    }
    const v = repliesById.get(it.id)
    if (!v) { it.verdict = 'unable'; it.correction = 'the second inspector gave no verdict'; unverified.push(`${it.id}: no second verdict`); continue }
    if (it.visual && v.locator !== it.locator) {
      it.verdict = 'unable'
      it.correction = 'the second inspector verdict locator did not match the requested visual unit'
      unverified.push(`${it.id}: ${it.correction}`)
      continue
    }
    if (v.verdict !== it.verdict) {
      const first = it.verdict
      it.verdict = 'unable'
      it.correction = `inspectors disagree: first ${first}, second ${v.verdict}; re-inspect`
    }
  }
})

// Binding: a pass without a revision cannot be bound, so it is unable.
for (const it of items) {
  if (it.verdict === 'pass' && !revision) { it.verdict = 'unable'; it.correction = 'no stable revision id, so this pass cannot be bound to a revision' }
}
if (sampled) unverified.push('ranges were sampled: coverage is not complete')

const notInspected = units.filter((u) => !inspected.has(u.id)).map((u) => u.id)
const coverage = {
  inspected: units.filter((u) => inspected.has(u.id)).map((u) => u.id),
  notInspected,
  complete: notInspected.length === 0 && units.length > 0 && !sampled,
}
const transcriptOnly = !CAP.audio && units.some((u) => needs(u).includes('audio'))

return {
  revision,
  items: items.map(({ id, verdict, locator, severity, evidence, correction }) => ({ id, verdict, locator, severity, evidence, correction })),
  coverage,
  transcriptOnly,
  verified: unverified.length === 0,
  unverified,
  pushed: false,
}

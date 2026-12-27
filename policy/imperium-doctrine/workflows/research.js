export const meta = {
  name: 'research',
  description: 'Doctrine research sweep: parallel researchers each searching one way, dedupe and rank sources, deep-read the best, completeness check, cited synthesis',
  whenToUse: 'An external-evidence question that one search angle would miss: compare options, survey a field, or verify claims with citations.',
  phases: [
    { title: 'Sweep', detail: 'one researcher per search modality, each blind to the others' },
    { title: 'Read', detail: 'deep-read each ranked source into cited claims' },
    { title: 'Check', detail: 'completeness critic: unread sources, unverified claims, missing modalities' },
    { title: 'Synthesize', detail: 'cited evidence ledger and answer with confidence and gaps' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

// doctrine:reply-schemas:begin
const STRICT_REPLIES = {
  Sources: {"type":"object","properties":{"sources":{"type":"array","items":{"type":"object","properties":{"relevance":{"type":"number"},"title":{"type":"string"},"url":{"type":"string"},"why":{"type":"string"}},"required":["relevance","title","url","why"],"additionalProperties":false}}},"required":["sources"],"additionalProperties":false},
  Ledger: {"type":"object","properties":{"sources":{"type":"array","items":{"type":"object","properties":{"claims":{"type":"array","items":{"type":"object","properties":{"claim":{"type":"string"},"quote":{"type":"string"},"strength":{"type":"string","enum":["strong","moderate","weak"]}},"required":["claim","quote","strength"],"additionalProperties":false}},"date":{"type":"string"},"url":{"type":"string"}},"required":["claims","date","url"],"additionalProperties":false}}},"required":["sources"],"additionalProperties":false},
  Reading: {"type":"object","properties":{"claims":{"type":"array","items":{"type":"object","properties":{"claim":{"type":"string"},"quote":{"type":"string"},"strength":{"type":"string","enum":["strong","moderate","weak"]}},"required":["claim","quote","strength"],"additionalProperties":false}},"date":{"type":"string"}},"required":["claims","date"],"additionalProperties":false},
  Gaps: {"type":"object","properties":{"gaps":{"type":"array","items":{"type":"object","properties":{"gap":{"type":"string"},"search":{"type":"string"}},"required":["gap","search"],"additionalProperties":false}}},"required":["gaps"],"additionalProperties":false},
  Summary: {"type":"object","properties":{"answer":{"type":"string"},"claims":{"type":"array","items":{"type":"object","properties":{"claim":{"type":"string"},"sources":{"type":"array","items":{"type":"string"}},"strength":{"type":"string"}},"required":["claim","sources","strength"],"additionalProperties":false}},"confidence":{"type":"string","enum":["high","medium","low"]},"gaps":{"type":"array","items":{"type":"string"}}},"required":["answer","claims","confidence","gaps"],"additionalProperties":false},
  Disagreements: {"type":"object","properties":{"disagreements":{"type":"array","items":{"type":"string"}}},"required":["disagreements"],"additionalProperties":false},
}
// doctrine:reply-schemas:end
const strictReplies = args?.replyFormat === 'ratio-strict-v1'
const replySchema = (legacy, report) => strictReplies ? STRICT_REPLIES[report] : legacy

/*
 * Imperium Doctrine built-in workflow: research. Read-only toward code; writes only the optional report file.
 * Class: feature swarm (needs its trigger word). Nesting: none (no child workflows).
 * Swarm size: one researcher per modality (default 5), one reader per kept source (capped by `depth`, drops logged),
 * completeness critics with gap-filling rounds (tier 1: none, tier 2: one, tier 3: until dry, at most 3), one synthesizer.
 *
 * args (object; a string is read as the question):
 *   question    string     the research question
 *   context     string     optional: why it is asked, constraints, what is already known
 *   modalities  [string]   optional search angles (default: primary sources and official docs, academic papers,
 *                          code and repositories, issue trackers and changelogs, practitioner reports)
 *   depth       number     optional: sources to deep-read (default 12; tier 1: 4, tier 3: 24)
 *   tier        number     optional intensity 1-3 (default 2): tier 1 is 2 agents (one researcher sweeps 2 modalities
 *                          and reads its own sources, one synthesizer) with no completeness check;
 *                          tier 3 repeats the completeness check until it finds no gap (at most 3 rounds)
 *   report      string     optional absolute path for the synthesizer's Markdown report
 *   blindCritic boolean    optional (default false; tier 2 and 3 only): the completeness critic already sees only the
 *                          question and the evidence ledger; with this set, the critic is told so, and a second critic
 *                          reads the finished answer after synthesis. Its disagreements are kept as gaps, never voted on.
 *                          Tier 1 has no critic and ignores it.
 *   record      boolean    optional (default false): also return a paper-research record, built in code from the run
 *                          (goal, exact prompt, methods, dates, sources, limitations); nothing is written
 *
 * returns {
 *   question, answer, confidence: 'high' | 'medium' | 'low',
 *   claims: [{ claim, sources: [url], strength }], gaps: [string],
 *   coverage: { modalities: [string], failedModalities: [string], sources: number, read: number, dropped: number },
 *   record: optional { goal, prompt: { question, context }, methods, dates: [string], sources: [url], limitations: [string] },
 * }
 */

// Model per stage at the minimum capable tier (Doctrine minimum-capable rule): ECON (haiku) for explorers and source
// sweeps, SPEC (sonnet) for critics, debuggers, researchers, architects and innovators, FRONT (opus) only for a security
// auditor on a boundary.
const ECON = { model: TIERS.economy, effort: 'low' }
const SPEC = { model: TIERS.specialist, effort: 'medium' }
const FRONT = { model: TIERS.frontier, effort: 'high' }

const a = typeof args === 'string' ? { question: args } : (args || {})
const question = a.question || ''
const TIER = a.tier || 2
const DEPTH = a.depth || (TIER <= 1 ? 4 : TIER >= 3 ? 24 : 12)
const ALL_MODALITIES = a.modalities || [
  'primary sources and official documentation',
  'academic papers and preprints',
  'code, repositories and reference implementations',
  'issue trackers, changelogs and release notes',
  'practitioner reports, benchmarks and post-mortems',
]
const MODALITIES = a.modalities ? ALL_MODALITIES : ALL_MODALITIES.slice(0, TIER <= 1 ? 2 : 5)
const ctx = a.context ? `\nContext: ${a.context}` : ''
const RULES = 'Follow the Doctrine research skill: prefer primary sources, record dates and versions, separate evidence from inference. Do not edit code, commit or push.'
const BLIND = a.blindCritic === true
const RECORD = a.record === true
// Blind-first (DCT-ORIGWF/13): the first critic is told it sees no answer yet. Empty when the flag is unset, so the default prompt is unchanged.
const blindNote = BLIND ? '\nYou see only the question and the evidence ledger: no answer has been written yet. Assess the evidence before anything else.' : ''

const SOURCES = {
  type: 'object',
  properties: { sources: { type: 'array', items: { type: 'object', properties: { url: { type: 'string' }, title: { type: 'string' }, why: { type: 'string' }, relevance: { type: 'number' } }, required: ['url', 'title', 'why', 'relevance'] } } },
  required: ['sources'],
}
const CLAIMS = {
  type: 'object',
  properties: { claims: { type: 'array', items: { type: 'object', properties: { claim: { type: 'string' }, quote: { type: 'string' }, strength: { type: 'string', enum: ['strong', 'moderate', 'weak'] } }, required: ['claim', 'quote', 'strength'] } }, date: { type: 'string' } },
  required: ['claims', 'date'],
}
const GAPS = {
  type: 'object',
  properties: { gaps: { type: 'array', items: { type: 'object', properties: { gap: { type: 'string' }, search: { type: 'string' } }, required: ['gap', 'search'] } } },
  required: ['gaps'],
}
const DISAGREE = {
  type: 'object',
  properties: { disagreements: { type: 'array', items: { type: 'string' } } },
  required: ['disagreements'],
}
const FINAL = {
  type: 'object',
  properties: {
    answer: { type: 'string' },
    confidence: { type: 'string', enum: ['high', 'medium', 'low'] },
    claims: { type: 'array', items: { type: 'object', properties: { claim: { type: 'string' }, sources: { type: 'array', items: { type: 'string' } }, strength: { type: 'string' } }, required: ['claim', 'sources', 'strength'] } },
    gaps: { type: 'array', items: { type: 'string' } },
  },
  required: ['answer', 'confidence', 'claims', 'gaps'],
}

const sweep = (m, label) => agent(
  `Research sweep. Question: ${question}${ctx}
Search only by this angle: ${m}. Return the most relevant sources you found (URL, title, why it matters, relevance 0-1). Do not deep-read yet. ${RULES}`,
  { label, phase: 'Sweep', schema: replySchema(SOURCES, 'Sources'), model: ECON.model, effort: ECON.effort, agentType: 'doctrine:researcher' }
)
const read = (s) => agent(
  `Deep-read this source for the question "${question}"${ctx}
Source: ${s.title} <${s.url}>
Extract the claims that bear on the question, each with a short supporting quote (under 15 words) and its strength; give the source date. ${RULES}`,
  { label: `read:${s.title.slice(0, 40)}`, phase: 'Read', schema: replySchema(CLAIMS, 'Reading'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:researcher' }
)

// Tier 1 ("cook"): 2 agents in total. One researcher sweeps the first two modalities and deep-reads its best sources
// itself; one synthesizer writes the cited answer. No completeness check.
if (TIER <= 1) {
  log(`tier 1: 1 researcher (sweep + read, ${MODALITIES.join(' and ')}, up to ${DEPTH} sources) + 1 synthesizer; no completeness check`)
  phase('Sweep')
  const LEDGER = {
    type: 'object',
    properties: { sources: { type: 'array', items: { type: 'object', properties: { url: { type: 'string' }, date: { type: 'string' }, claims: CLAIMS.properties.claims }, required: ['url', 'date', 'claims'] } } },
    required: ['sources'],
  }
  const swept1 = await agent(
    `Research question: ${question}${ctx}
Search by these angles: ${MODALITIES.join('; ')}. Deep-read the ${DEPTH} most relevant sources and, for each, extract the claims that bear on the question with a short supporting quote (under 15 words), a strength and the source date. ${RULES}`,
    { label: 'sweep+read', phase: 'Read', schema: replySchema(LEDGER, 'Ledger'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:researcher' }
  )
  const ledger1 = swept1?.sources || []
  phase('Synthesize')
  const final1 = ledger1.length ? await agent(
    `Synthesize the research on "${question}"${ctx}
Build a cited answer: each claim with its source URLs and strength, an overall confidence, and the gaps that remain (no completeness check ran). Distinguish evidence from inference.${a.report ? ` Also write the full report as Markdown to ${a.report}; write nothing else.` : ' Write no files.'}
Ledger:
${JSON.stringify(ledger1, null, 1)}`,
    { label: 'synthesize', phase: 'Synthesize', schema: replySchema(FINAL, 'Summary'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:researcher' }
  ) : null
  return {
    question,
    ...(final1 || { answer: null, confidence: 'low', claims: [], gaps: [swept1 ? 'no sources found' : 'research agent failed'] }),
    coverage: { modalities: MODALITIES, failedModalities: swept1 ? [] : MODALITIES, sources: ledger1.length, read: ledger1.length, dropped: 0 },
  }
}

log(`Research: ${MODALITIES.length} modalities -> ${MODALITIES.length} researchers; up to ${DEPTH} deep reads`)
phase('Sweep')
const swept = await parallel(MODALITIES.map((m, i) => () => sweep(m, `sweep:${i + 1}`)))
const failedModalities = MODALITIES.filter((m, i) => !swept[i])
// Barrier justified: dedupe and rank across every modality before the expensive deep reads.
const byUrl = new Map()
for (const s of swept.filter(Boolean).flatMap((r) => r.sources)) {
  const key = s.url.replace(/[#?].*$/, '').replace(/\/+$/, '').toLowerCase()
  if (!byUrl.has(key) || byUrl.get(key).relevance < s.relevance) byUrl.set(key, s)
}
const ranked = [...byUrl.values()].sort((x, y) => y.relevance - x.relevance)
const kept = ranked.slice(0, DEPTH)
if (ranked.length > kept.length) log(`Deep-reading the top ${kept.length} of ${ranked.length} sources; ${ranked.length - kept.length} lower-ranked dropped`)

phase('Read')
const readAll = async (list) => (await pipeline(list, async (s) => ({ source: s, read: await read(s) }))).filter((r) => r && r.read)
const notes = await readAll(kept)

phase('Check')
const ledger = () => notes.map((n) => ({ url: n.source.url, date: n.read.date, claims: n.read.claims }))
const urlKey = (u) => u.replace(/[#?].*$/, '').replace(/\/+$/, '').toLowerCase()
const ROUNDS = TIER <= 1 ? 0 : TIER >= 3 ? 3 : 1
let gaps = []
let gapRounds = 0
for (let round = 1; round <= ROUNDS; round++) {
  const check = await agent(
    `Completeness critic (round ${round}) for research on "${question}"${ctx}
Modalities run: ${MODALITIES.join('; ')}${failedModalities.length ? ` (failed: ${failedModalities.join('; ')})` : ''}. Sources read: ${notes.length}.${blindNote}
List what is missing: an unrun search angle, a claim with a single weak source, a contradiction left unresolved, an obvious source not read. Give one concrete search for each gap; return none if coverage is adequate.
Ledger:
${JSON.stringify(ledger(), null, 1)}`,
    { label: `completeness:${round}`, phase: 'Check', schema: replySchema(GAPS, 'Gaps'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
  )
  gaps = check?.gaps || []
  if (!gaps.length) break
  gapRounds++
  log(`Completeness round ${round}/${ROUNDS}: ${gaps.length} gap(s); filling`)
  const more = await parallel(gaps.map((g, i) => () => sweep(`${g.search} (gap: ${g.gap})`, `gap:${round}.${i + 1}`)))
  const fresh = more.filter(Boolean).flatMap((r) => r.sources).filter((s) => !byUrl.has(urlKey(s.url))).sort((x, y) => y.relevance - x.relevance)
  const extra = fresh.slice(0, gaps.length * 2)
  if (fresh.length > extra.length) log(`Gap round ${round}: reading ${extra.length} of ${fresh.length} new sources; the rest dropped`)
  for (const s of extra) byUrl.set(urlKey(s.url), s)
  notes.push(...(await readAll(extra)))
  if (round === ROUNDS) log(`Completeness rounds exhausted (${ROUNDS}); remaining gaps are reported, not filled`)
}
if (!ROUNDS) log('Tier 1: completeness check skipped')

phase('Synthesize')
const final = await agent(
  `Synthesize the research on "${question}"${ctx}
Build a cited answer: each claim with its source URLs and strength, an overall confidence, and the gaps that remain${gaps.length ? ` (the completeness critic named: ${gaps.map((g) => g.gap).join('; ')})` : ''}. Distinguish evidence from inference.${a.report ? ` Also write the full report as Markdown to ${a.report}; write nothing else.` : ' Write no files.'}
Ledger:
${JSON.stringify(ledger(), null, 1)}`,
  { label: 'synthesize', phase: 'Synthesize', schema: replySchema(FINAL, 'Summary'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:researcher' }
)

const out = final || { answer: null, confidence: 'low', claims: [], gaps: ['synthesis agent failed'] }
// Blind-first second call (DCT-ORIGWF/13): only now does a critic read the finished answer, and it reports disagreements only.
let draftGaps = []
if (BLIND && final) {
  const draft = await agent(
    `Draft critic for research on "${question}"${ctx}
The evidence ledger was assessed before this answer was read. Compare the answer with the ledger: list each place where its answer, confidence or claims go beyond or disagree with the ledger. Return none if there are none. Keep each disagreement as stated; do not weigh or vote on them.
Answer:
${JSON.stringify(final, null, 1)}
Ledger:
${JSON.stringify(ledger(), null, 1)}`,
    { label: 'draft-critic', phase: 'Check', schema: replySchema(DISAGREE, 'Disagreements'), model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
  )
  draftGaps = draft ? (draft.disagreements ?? []).map((d) => `draft critic disagreement: ${d}`) : ['draft critic failed; the answer was not checked against the ledger']
}

// Paper-research record (DCT-ORIGWF/13): assembled in code from this run's own facts; the script writes nothing.
const record = RECORD ? {
  goal: question,
  prompt: { question, context: a.context ?? null },
  methods: `${MODALITIES.length} search angles; ${kept.length} of ${ranked.length} sources deep-read; completeness rounds allowed ${ROUNDS}, gap rounds run ${gapRounds}; ${BLIND ? 'blind-first critic on' : 'blind-first critic off'}`,
  dates: [...new Set(notes.map((n) => n.read.date).filter(Boolean))].sort(),
  sources: ledger().map((s) => s.url),
  limitations: [...out.gaps, ...draftGaps],
} : undefined

return {
  question,
  ...out,
  ...(draftGaps.length ? { gaps: [...out.gaps, ...draftGaps] } : {}),
  coverage: { modalities: MODALITIES, failedModalities, sources: ranked.length, read: notes.length, dropped: ranked.length - kept.length },
  ...(record ? { record } : {}),
}

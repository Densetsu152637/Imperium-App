// The swarm trigger lexicon (orchestrations/triggers.json): the machine-readable form of the Opt-in and Intensity
// ladder sections of skills/swarm/SKILL.md. `resolveTier` maps one trigger phrase to its tier (1 to 3, or null when it
// is not a trigger); `lexiconFindings` lists every place where the lexicon and the skill disagree. The docs checker
// reports those findings as errors (rule 17), and tests/check-docs/swarm-lexicon.mjs holds the tier arithmetic.

const norm = (s) => String(s).trim().toLowerCase().replace(/\s+/g, ' ');

/** The explicit phrase-to-tier map of the lexicon. */
function explicitTiers(lexicon) {
  const map = new Map();
  for (const [tier, words] of Object.entries(lexicon.tiers)) {
    for (const w of words) map.set(norm(w), Number(tier));
  }
  return map;
}

/**
 * The tier a base word gives on its own: the explicit lexicon entry, or the bare-intensifier tier when the word is a bare
 * intensifier ("full send"). Undefined when the word is neither, so a modifier cannot attach to it.
 */
function baseTier(lexicon, explicit, word) {
  if (explicit.has(word)) return explicit.get(word);
  if (lexicon.bareIntensifiers.map(norm).includes(word)) return lexicon.bareIntensifierTier;
  return undefined;
}

/**
 * The tier a modifier and a base phrase give: an intensifier moves the base one tier up, a diminisher one down. The
 * base is any lexicon word, including a bare intensifier ("mega full send"). A bare phrase from `bareIntensifiers`
 * ("full send") has no base word and takes `bareIntensifierTier` as its base. Null when the phrase has no trigger shape.
 */
export function tierByModifier(lexicon, phrase) {
  const p = norm(phrase);
  const [lo, hi] = lexicon.tierRange;
  const clamp = (n) => Math.min(hi, Math.max(lo, n));
  const explicit = explicitTiers(lexicon);
  // "go full send" is the skill example of the bare intensifier; no other leading "go" is stripped.
  const bare = p.replace(/^go (?=full send$)/, '');
  if (lexicon.bareIntensifiers.map(norm).includes(bare)) return clamp(lexicon.bareIntensifierTier + 1);
  for (const m of lexicon.intensifiers.map(norm)) {
    if (!p.startsWith(`${m} `)) continue;
    const base = baseTier(lexicon, explicit, p.slice(m.length + 1));
    if (base !== undefined) return clamp(base + 1);
  }
  for (const m of lexicon.diminishers.map(norm)) {
    if (!p.startsWith(`${m} `)) continue;
    const base = baseTier(lexicon, explicit, p.slice(m.length + 1));
    if (base !== undefined) return clamp(base - 1);
  }
  return null;
}

/** The tier of a trigger phrase: the explicit lexicon entry when there is one, else the modifier arithmetic. */
export function resolveTier(lexicon, phrase) {
  const explicit = explicitTiers(lexicon);
  const p = norm(phrase);
  if (explicit.has(p)) return explicit.get(p);
  return tierByModifier(lexicon, p);
}

/** The longest phrase, in words, that the lexicon can hold: a scan never tries a longer window than this. */
const MAX_PHRASE_WORDS = 6;

const escapeRegExp = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/**
 * True when the words before position `i` are a "go" followed only by modifiers (intensifiers or diminishers, and the
 * bare "full send"): "go swarm", "go cook" and "go mega swarm" are deliberate non-triggers. The check reads the
 * nearest "go" back from `i`; a different word in between ("go check and swarm") ends the lead, so no prefix applies.
 */
function goLed(words, i, modifierRun) {
  for (let j = i - 1; j >= 0 && i - j <= MAX_PHRASE_WORDS; j--) {
    if (words[j] === 'go') return modifierRun.test(words.slice(j + 1, i).join(' '));
  }
  return false;
}

/**
 * Every trigger inside a sentence, read left to right: at each word the longest window that resolves to a tier wins,
 * and the scan resumes after it, so "let it cook" counts once and not again as "cook". Returns `{ phrase, tier }` items.
 * A sentence with no trigger returns an empty list; an opt-in example must return exactly one (see lexiconFindings).
 *
 * Words are split on whitespace and punctuation but not on hyphens, so "fan-out" is one word and not the phrase
 * "fan out" (resolveTier reads it the same way). A single-word or modified trigger led by "go" is skipped, except
 * "go full send" (see tierByModifier); an explicit multi-word phrase after "go" still counts.
 * Negation, quotes, code spans and the ordinary sense ("a swarm of bees") are not modelled here: the swarm skill
 * judges those, and an opt-in example is only checked for its count of triggers.
 */
export function triggersIn(lexicon, sentence) {
  const words = norm(sentence).split(/[^a-z0-9-]+/).filter(Boolean);
  const modifierRun = new RegExp(
    `^(?:(?:${[...lexicon.intensifiers, ...lexicon.diminishers].map(norm).map(escapeRegExp).join('|')}) ?)*$`,
  );
  const explicit = explicitTiers(lexicon);
  const modifiers = new Set([...lexicon.intensifiers, ...lexicon.diminishers].map(norm));
  const found = [];
  let i = 0;
  while (i < words.length) {
    // After "go", only an explicit multi-word phrase ("go fan out", "go send the army") still triggers; a single word
    // or a modified one ("go swarm", "go mega swarm", even where "mega swarm" is itself listed) does not.
    const led = goLed(words, i, modifierRun);
    let step = 0;
    for (let n = Math.min(MAX_PHRASE_WORDS, words.length - i); n >= 1 && step === 0; n--) {
      const phrase = words.slice(i, i + n).join(' ');
      if (led && !(n > 1 && explicit.has(phrase) && !modifiers.has(words[i]))) continue;
      const tier = resolveTier(lexicon, phrase);
      if (tier !== null) {
        found.push({ phrase, tier });
        step = n;
      }
    }
    i += step || 1;
  }
  return found;
}

/** The lines under `## <title>` up to the next level-two heading, or null when the heading is missing. */
function sectionOf(text, title) {
  const lines = text.split(/\r?\n/);
  const start = lines.findIndex((l) => l === `## ${title}`);
  if (start < 0) return null;
  const body = [];
  for (const l of lines.slice(start + 1)) {
    if (l.startsWith('## ')) break;
    body.push(l);
  }
  return body.join('\n');
}

/** The mode (such as zerg) a sentence names with one of its phrases as whole words, or null. A mode is no tier. */
export function modeIn(lexicon, sentence) {
  const words = ` ${norm(sentence).split(/[^a-z0-9-]+/).filter(Boolean).join(' ')} `;
  const hit = Object.entries(lexicon.modes).find(([, phrases]) => phrases.some((phrase) => words.includes(` ${norm(phrase)} `)));
  return hit ? hit[0] : null;
}

const sameSet = (a, b) => {
  const x = [...new Set(a.map(norm))].sort();
  const y = [...new Set(b.map(norm))].sort();
  return x.length === y.length && x.every((v, i) => v === y[i]);
};

/** The list inside the first `<word> (...)` group of a skill section, unquoted, or null. */
function listAfter(text, word) {
  const m = new RegExp(`${word} \\(([^)]*)\\)`).exec(text);
  if (!m) return null;
  return m[1].split(',').map((s) => s.trim().replace(/^"|"$/g, ''));
}

/**
 * Every disagreement between the lexicon and the skill text (skills/swarm/SKILL.md), as readable messages. An empty
 * list means the lexicon matches the skill's Opt-in and Intensity ladder sections exactly.
 * @param {object} lexicon the parsed triggers.json
 * @param {string} skillText the text of skills/swarm/SKILL.md
 */
export function lexiconFindings(lexicon, skillText) {
  const out = [];
  const ladder = sectionOf(skillText, 'Intensity ladder');
  const optIn = sectionOf(skillText, 'Opt-in');
  if (ladder === null) return ['skill has no "## Intensity ladder" section'];
  if (optIn === null) return ['skill has no "## Opt-in" section'];

  // Tier table: one row per tier, its words listed in the second column.
  const rows = new Map();
  for (const l of ladder.split('\n')) {
    const m = /^\|\s*([123])\s*\|\s*([^|]+?)\s*\|/.exec(l);
    if (m) rows.set(Number(m[1]), m[2].split(',').map((s) => s.trim()));
  }
  for (const tier of [1, 2, 3]) {
    const words = lexicon.tiers[String(tier)] ?? [];
    if (!rows.has(tier)) out.push(`skill tier table has no row for tier ${tier}`);
    else if (!sameSet(rows.get(tier), words)) {
      out.push(`tier ${tier} words differ: skill [${rows.get(tier).join(', ')}], lexicon [${words.join(', ')}]`);
    }
  }

  // Intensifiers and diminishers, quoted in the ladder prose.
  const ints = listAfter(ladder, 'Intensifiers');
  if (!ints || !sameSet(ints, lexicon.intensifiers)) {
    out.push(`intensifiers differ: skill [${(ints ?? []).join(', ')}], lexicon [${lexicon.intensifiers.join(', ')}]`);
  }
  const dims = listAfter(ladder, '[Dd]iminishers');
  if (!dims || !sameSet(dims, lexicon.diminishers)) {
    out.push(`diminishers differ: skill [${(dims ?? []).join(', ')}], lexicon [${lexicon.diminishers.join(', ')}]`);
  }
  const [lo, hi] = lexicon.tierRange;
  if (!ladder.includes(`within ${lo}-${hi}`)) out.push(`skill does not state the tier range ${lo}-${hi}`);
  const bare = /takes tier (\d) as its base/.exec(ladder);
  if (!bare || Number(bare[1]) !== lexicon.bareIntensifierTier) {
    out.push(`skill does not state that a bare intensifier takes tier ${lexicon.bareIntensifierTier} as its base`);
  }
  for (const word of lexicon.bareIntensifiers) {
    if (!ladder.includes(`bare "${word}"`)) out.push(`skill does not state the bare intensifier "${word}"`);
  }

  // Each explicit compound must equal the modifier arithmetic on its base word.
  for (const [tier, words] of Object.entries(lexicon.tiers)) {
    for (const w of words) {
      const arithmetic = tierByModifier(lexicon, w);
      if (arithmetic !== null && arithmetic !== Number(tier)) {
        out.push(`"${w}" is tier ${tier} but its modifier arithmetic gives ${arithmetic}`);
      }
    }
  }

  // Modes have their own table: a mode word selects no tier.
  const modes = new Map();
  const table = /^\|\s*Mode\s*\|\s*Words\s*\|\n\|[-| ]+\|\n((?:\|.*\n?)*)/m.exec(ladder);
  for (const l of table ? table[1].split('\n') : []) {
    const m = /^\|\s*([\w-]+)\s*\|\s*([^|]+?)\s*\|/.exec(l);
    if (m) modes.set(m[1], m[2].split(',').map((s) => s.trim()));
  }
  if (!sameSet([...modes.keys()], Object.keys(lexicon.modes))) out.push(`modes differ: skill [${[...modes.keys()].join(', ')}], lexicon [${Object.keys(lexicon.modes).join(', ')}]`);
  for (const [mode, words] of Object.entries(lexicon.modes)) {
    if (modes.has(mode) && !sameSet(modes.get(mode), words)) out.push(`mode ${mode} words differ: skill [${modes.get(mode).join(', ')}], lexicon [${words.join(', ')}]`);
    for (const word of words) if (triggersIn(lexicon, word).length) out.push(`mode word "${word}" must select no tier`);
  }
  for (const example of lexicon.optIn.modeClear) {
    if (!optIn.toLowerCase().includes(example.toLowerCase())) out.push(`Opt-in section does not show "${example}"`);
    if (!modeIn(lexicon, example)) out.push(`mode example "${example}" names no mode`);
  }
  for (const example of lexicon.exclusions.ordinary) if (modeIn(lexicon, example)) out.push(`ordinary example "${example}" must name no mode`);

  // Opt-in examples and exclusion classes must appear in the Opt-in section.
  const optInLower = optIn.toLowerCase();
  for (const example of [...lexicon.optIn.clear, ...lexicon.exclusions.ordinary]) {
    if (!optInLower.includes(example.toLowerCase())) out.push(`Opt-in section does not show "${example}"`);
  }
  // Each clear example is one sentence with exactly one trigger, so the list is resolvable, not only quotable.
  for (const example of lexicon.optIn.clear) {
    const hits = triggersIn(lexicon, example);
    if (hits.length !== 1) out.push(`clear opt-in example "${example}" must hold exactly one trigger, found ${hits.length}`);
  }
  if (!optInLower.includes('ordinary sense')) out.push('Opt-in section does not state the ordinary exclusion ("ordinary sense")');
  // Each exclusion class is quoted in the skill exactly as the lexicon holds it, so an edited lexicon string is a finding.
  const ex = lexicon.exclusions;
  const forms = [['negated', `"${ex.negated}"`], ['quoted', ex.quoted], ['codeSpan', ex.codeSpan], ['injected', ex.injected]];
  for (const [cls, form] of forms) {
    if (!optInLower.includes(form.toLowerCase())) out.push(`Opt-in section does not state the ${cls} exclusion "${form}"`);
  }
  const b = lexicon.optIn.borderline;
  if (!optIn.includes(b.example) || !optInLower.includes(b.ask)) {
    out.push(`Opt-in section does not show the borderline example "${b.example}"`);
  }
  return out;
}

const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const isStringList = (v) => Array.isArray(v) && v.every((w) => typeof w === 'string');

/**
 * The first schema problem in a parsed lexicon, or null when its shape is what the rest of this module reads. Checked
 * here so a malformed file becomes a finding; the lookups in lexiconFindings and resolveTier assume this shape.
 */
export function lexiconShapeError(lexicon) {
  if (!isObject(lexicon)) return 'the top level is not an object';
  if (lexicon.schema !== 'doctrine-swarm-lexicon/1') return 'schema is not "doctrine-swarm-lexicon/1"';
  if (!isObject(lexicon.tiers)) return 'tiers is not an object';
  for (const tier of ['1', '2', '3']) {
    if (!isStringList(lexicon.tiers[tier])) return `tiers["${tier}"] is not a list of strings`;
  }
  // An extra key would be read by explicitTiers (a phrase could resolve to tier 4): the keys are exactly the three rungs.
  if (Object.keys(lexicon.tiers).sort().join(',') !== '1,2,3') return 'tiers has keys other than "1", "2" and "3"';
  for (const key of ['intensifiers', 'diminishers', 'bareIntensifiers']) {
    if (!isStringList(lexicon[key])) return `${key} is not a list of strings`;
  }
  if (!isObject(lexicon.modes) || !Object.values(lexicon.modes).every(isStringList)) return 'modes is not an object of string lists';
  const range = lexicon.tierRange;
  if (!Array.isArray(range) || range.length !== 2 || range[0] !== 1 || range[1] !== 3) {
    return 'tierRange is not [1, 3]';
  }
  if (!Number.isFinite(lexicon.bareIntensifierTier)) return 'bareIntensifierTier is not a number';
  if (!isObject(lexicon.optIn) || !isStringList(lexicon.optIn.clear)) return 'optIn.clear is not a list of strings';
  if (!isStringList(lexicon.optIn.modeClear)) return 'optIn.modeClear is not a list of strings';
  if (!isObject(lexicon.optIn.borderline) || typeof lexicon.optIn.borderline.example !== 'string'
    || typeof lexicon.optIn.borderline.ask !== 'string') {
    return 'optIn.borderline needs string example and ask fields';
  }
  if (!isObject(lexicon.exclusions) || !isStringList(lexicon.exclusions.ordinary)) {
    return 'exclusions.ordinary is not a list of strings';
  }
  for (const key of ['negated', 'quoted', 'codeSpan', 'injected']) {
    if (typeof lexicon.exclusions[key] !== 'string') return `exclusions.${key} is not a string`;
  }
  return null;
}

/** Read and parse a lexicon file's text; a JSON or schema error is returned as a finding instead of thrown. */
export function parseLexicon(text) {
  let lexicon;
  try {
    lexicon = JSON.parse(text);
  } catch (e) {
    return { lexicon: null, error: `orchestrations/triggers.json is not valid JSON: ${e.message}` };
  }
  const shape = lexiconShapeError(lexicon);
  if (shape) return { lexicon: null, error: `orchestrations/triggers.json does not match the lexicon schema: ${shape}` };
  return { lexicon, error: null };
}

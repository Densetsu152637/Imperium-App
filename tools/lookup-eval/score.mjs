// Deterministic scoring, the paired bootstrap, the verdict and the record check of the L8 run.

export const MINIMUM = { definition: 100, signature: 100, control: 50 };
export const LIMITS = { gain: 0.1, unnecessary: 0.15, warmMedianMs: 500 };
export const BOOTSTRAP = { seed: 69080, resamples: 10000 };
export const LOOKUP_SCHEMA = 1;
const LOOKUP_TOOL = /(^|__)lookup$/;

const words = (text) => String(text ?? "").toLowerCase().replace(/\s+/g, " ").trim();

/** Whitespace runs become one space, and spaces next to punctuation are dropped. */
export const signatureForm = (text) =>
  String(text ?? "")
    .replace(/\s+/g, " ")
    .replace(/ ?([^\w ]) ?/g, "$1")
    .trim();

export function isCorrect(kind, answer, keys) {
  if (kind === "signature") {
    const found = signatureForm(answer);
    return keys.some((key) => found.includes(signatureForm(key)));
  }
  const found = words(answer);
  if (kind === "definition") return keys.some((key) => found.includes(words(key)));
  // Control answers are short: the key must stand as its own word.
  return keys.some((key) => {
    const escaped = words(key).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return new RegExp(`(^|[^a-z0-9])${escaped}($|[^a-z0-9])`).test(found);
  });
}

/** How many times the run called the lookup tool, directly or through `call_tool`. */
export function lookupCalls(transcript) {
  let count = 0;
  for (const message of transcript ?? []) {
    for (const call of message.tool_calls ?? []) {
      const name = call.function?.name ?? "";
      let target = name;
      if (name === "call_tool") {
        try {
          target = JSON.parse(call.function.arguments).name ?? "";
        } catch {
          target = "";
        }
      }
      if (LOOKUP_TOOL.test(target)) count += 1;
    }
  }
  return count;
}

function mulberry32(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Lower end of the two-sided 95 % percentile bootstrap of the mean paired difference. */
export function pairedLowerBound(without, withArm, { seed, resamples } = BOOTSTRAP) {
  const n = without.length;
  if (n === 0 || withArm.length !== n) return null;
  const differences = without.map((value, i) => Number(withArm[i]) - Number(value));
  const random = mulberry32(seed);
  const means = [];
  for (let r = 0; r < resamples; r += 1) {
    let sum = 0;
    for (let i = 0; i < n; i += 1) sum += differences[Math.floor(random() * n)];
    means.push(sum / n);
  }
  means.sort((a, b) => a - b);
  return means[Math.floor(0.025 * resamples)];
}

export function median(values) {
  if (!values.length) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

const bits = (outcomes) => [...outcomes].map(Number);
const rate = (outcomes) =>
  outcomes.length ? bits(outcomes).reduce((a, b) => a + b, 0) / outcomes.length : null;

/**
 * Every derived number and the verdict, from the per-item outcomes (strings of 0 and 1) and the
 * latencies. `fail` beats `not shown`, and only a run with neither passes.
 */
export function judge({ arms, latency, errors = 0 }) {
  const failed = [];
  const unshown = [];
  const sets = {};
  for (const kind of ["definition", "signature"]) {
    const without = arms?.without?.[kind] ?? "";
    const withArm = arms?.with?.[kind] ?? "";
    const n = withArm.length;
    if (n < MINIMUM[kind] || without.length !== n) unshown.push(`${kind} set is too small`);
    const lower = pairedLowerBound(bits(without), bits(withArm));
    const gain = rate(withArm) === null || rate(without) === null ? null : rate(withArm) - rate(without);
    sets[kind] = { n, without: rate(without), with: rate(withArm), gain, gain_lower_95: lower };
    // The small tolerance keeps a gain of exactly 10 points from failing on rounding.
    if (gain !== null && gain < LIMITS.gain - 1e-9) failed.push(`${kind} gain is under 10 points`);
    if (lower === null || lower <= 0) unshown.push(`${kind} gain lower bound is not above 0`);
  }
  const control = arms?.with?.control_calls ?? "";
  if (control.length < MINIMUM.control) unshown.push("control set is too small");
  const unnecessary = rate(control);
  if (unnecessary !== null && unnecessary > LIMITS.unnecessary) {
    failed.push("unnecessary-call rate is over 15 %");
  }
  const warm = latency?.reference?.warm_median_ms;
  if (typeof warm !== "number") unshown.push("no reference latency");
  else if (warm >= LIMITS.warmMedianMs) failed.push("warm median latency is 500 ms or more");
  if (typeof latency?.reference?.cold_ms !== "number") unshown.push("no cold latency");
  if (typeof latency?.ci?.warm_median_ms !== "number") unshown.push("no CI latency beside it");
  if (errors > 0) unshown.push(`${errors} runs did not complete`);
  const verdict = failed.length ? "fail" : unshown.length ? "not shown" : "pass";
  return { sets, unnecessary_call_rate: unnecessary, verdict, reasons: [...failed, ...unshown] };
}

/** What is wrong with a record: missing fields, or numbers that do not follow from its outcomes. */
export function checkRecord(record) {
  const problems = [];
  if (typeof record?.model !== "string" || !record.model) problems.push("no model");
  if (record?.lookup_schema !== LOOKUP_SCHEMA) problems.push("lookup_schema is not 1");
  if (!Array.isArray(record?.packs) || record.packs.length === 0) problems.push("no packs");
  for (const pack of record?.packs ?? []) {
    if (!pack.name || !pack.version || !/^[0-9a-f]{64}$/.test(pack.sha256 ?? "")) {
      problems.push("a pack lacks its name, version or SHA-256");
    }
  }
  for (const arm of ["without", "with"]) {
    for (const kind of ["definition", "signature"]) {
      if (!/^[01]+$/.test(record?.arms?.[arm]?.[kind] ?? "")) {
        problems.push(`arm ${arm} has no ${kind} outcomes`);
      }
    }
  }
  if (problems.length) return problems;
  const again = judge(record);
  for (const key of ["sets", "unnecessary_call_rate", "verdict"]) {
    if (JSON.stringify(record[key]) !== JSON.stringify(again[key])) {
      problems.push(`${key} does not follow from the outcomes`);
    }
  }
  return problems;
}

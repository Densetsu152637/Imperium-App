// Exact, local references. Legacy prose can suggest a review but never adds an edge.
import { err, idCompare, ok } from './result.mjs';

export const REQUIREMENTS_SCHEMA_VERSION = 2;
/** The schema of a plan with forests. plan.forestBase keeps the schema it had before. */
export const FOREST_SCHEMA_VERSION = 3;
export const baseSchema = (plan) => (plan?.schema === FOREST_SCHEMA_VERSION ? plan.forestBase : plan?.schema);
export const requirementsOn = (plan) => baseSchema(plan) === REQUIREMENTS_SCHEMA_VERSION;

/** Require a deliberate migration before writing fields older tools cannot schedule. */
export function needsRequirementsSchema(plan) {
  return requirementsOn(plan) ? ok(null) : err('acceptance requirements need schema 2; run migrate --dry-run, then migrate');
}

/** Parse an exact artifact name and version, without interpreting the version as a range. */
export function artifactRef(text) {
  const match = /^([A-Za-z0-9](?:[A-Za-z0-9._/-]{0,62}[A-Za-z0-9])?)@([A-Za-z0-9](?:[A-Za-z0-9._+-]{0,62}[A-Za-z0-9])?)$/.exec(text);
  return match ? { artifact: match[1], version: match[2] } : null;
}

const artifactKey = ({ artifact, version }) => `${artifact}@${version}`;
const nonEmpty = (value) => typeof value === 'string' && value.length > 0;
const isRecord = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);

/** Validate the two typed reference shapes, including exact keys. */
export function validRequirements(list, idPattern) {
  return Array.isArray(list) && list.every((ref) => {
    if (!isRecord(ref)) return false;
    const keys = Object.keys(ref).length;
    if (keys === 1 && nonEmpty(ref.producer)) return idPattern.test(ref.producer);
    return keys === 2 && nonEmpty(ref.artifact) && nonEmpty(ref.version) && Boolean(artifactRef(artifactKey(ref))) &&
      [ref.artifact, ref.version].every((value) => !value.includes('@'));
  });
}

/** Identify malformed entries without treating the rest of the node as unreadable. */
export function malformedRequirements(item, idPattern) {
  if (!Object.hasOwn(item, 'requires')) return [];
  if (!Array.isArray(item.requires)) return ['requires'];
  return item.requires.flatMap((ref, index) => validRequirements([ref], idPattern) ? [] : [`requires[${index + 1}]`]);
}

/** Parse repeated CLI reference declarations. "none" explicitly classifies every mention as non-required. */
export function parseRequirements(values, idPattern) {
  if (!values) return ok(undefined);
  if (values.length === 1 && values[0] === 'none') return ok([]);
  const refs = values.map((value) => {
    if (value.startsWith('producer:') && idPattern.test(value.slice(9))) return { producer: value.slice(9) };
    return value.startsWith('artifact:') ? artifactRef(value.slice(9)) : null;
  });
  if (refs.includes(null)) return err('--requires takes producer:<ID>, artifact:<name>@<version>, or none by itself');
  if (new Set(refs.map((ref) => ref.producer ?? artifactKey(ref))).size !== refs.length) return err('--requires names a reference twice');
  return ok(refs);
}

/** Validate registry records. Duplicate exact versions are diagnosed at their use sites. */
export function validArtifacts(records, idPattern) {
  return Array.isArray(records) && records.every((record) => {
    if (!isRecord(record)) return false;
    const { artifact, version, producer, retired } = record;
    return validRequirements([{ artifact, version }], idPattern) && nonEmpty(producer) && idPattern.test(producer) &&
      (retired === undefined || typeof retired === 'boolean') &&
      Object.keys(record).every((key) => ['artifact', 'version', 'producer', 'retired'].includes(key));
  });
}

function append(map, key, value) {
  if (!map.has(key)) map.set(key, []);
  map.get(key).push(value);
}

/** Index exact live IDs, aliases, moves, split history and artifact versions once for one snapshot. */
export function indexReferences(plan, nodes) {
  const owners = new Map();
  const moves = new Map();
  const artifacts = new Map();
  const splits = new Map();
  for (const node of nodes.values()) {
    append(owners, node.id, node.id);
    for (const alias of node.aliases ?? []) append(owners, alias, node.id);
  }
  for (const move of plan.moves ?? []) for (const id of [move.id, ...(move.aliases ?? [])]) append(moves, id, move.ref);
  for (const artifact of Array.isArray(plan.artifacts) ? plan.artifacts : []) {
    if (artifact && artifact.artifact && artifact.version) append(artifacts, artifactKey(artifact), artifact);
  }
  for (const record of plan.revisions ?? []) {
    if (record.op === 'split' && typeof record.from === 'string' && Array.isArray(record.into)) {
      for (const part of record.into) if (typeof part === 'string') append(splits, record.from, part);
    }
  }
  return { owners, moves, artifacts, splits };
}

/** Resolve one producer and each of its split parts, through unambiguous aliases, or give the failed path. */
export function resolveProducer(index, id) {
  const discovered = new Map([[id, [id]]]);
  const producers = new Set();
  let unresolved;
  for (const [name, path] of discovered) {
    const owners = index.owners.get(name) ?? [];
    const moves = index.moves.get(name) ?? [];
    if (owners.length + moves.length > 1) {
      unresolved ??= { failure: 'ambiguous-producer', problem: `ambiguous producer ${name}`, path };
      continue;
    }
    if (moves.length) {
      unresolved ??= { failure: 'moved-producer', problem: `producer ${name} moved to ${moves[0]}`, path: [...path, moves[0]] };
      continue;
    }
    const owner = owners[0];
    if (!owner) {
      unresolved ??= { failure: 'missing-producer', problem: `missing producer ${name}`, path };
      continue;
    }
    producers.add(owner);
    // Parts recorded against either the original ID or the surviving ID still belong to the producer.
    for (const part of [...(index.splits.get(name) ?? []), ...(index.splits.get(owner) ?? [])]) {
      if (!discovered.has(part)) discovered.set(part, [...path, part]);
    }
  }
  return { producers: [...producers].sort(idCompare), ...unresolved };
}

function resolveReference(index, ref) {
  if ('producer' in ref) return resolveProducer(index, ref.producer);
  const key = artifactKey(ref);
  const records = index.artifacts.get(key) ?? [];
  if (records.length > 1) return { failure: 'ambiguous-artifact', problem: `ambiguous artifact ${key}`, path: [key] };
  const [record] = records;
  if (!record) return { failure: 'missing-artifact', problem: `missing artifact ${key}`, path: [key] };
  if (record.retired) return { failure: 'retired-artifact', problem: `retired artifact ${key}`, path: [key] };
  const outcome = resolveProducer(index, record.producer);
  return outcome.problem ? { ...outcome, path: [key, ...outcome.path] } : outcome;
}

function legacyReferences(index, item, depends) {
  const code = [...item.text.matchAll(/`([^`\r\n]+)`/g)].map((match) => match[1]);
  const named = [...item.text.matchAll(/\bproduced by\s+([A-Za-z0-9][A-Za-z0-9._/#-]*)/gi)].map((match) => match[1].replace(/\.+$/, ''));
  const versions = [...item.text.matchAll(/\b[A-Za-z0-9][A-Za-z0-9._/-]*@[A-Za-z0-9][A-Za-z0-9._+-]*/g)]
    .map((match) => match[0].replace(/\.+$/, ''));
  return [...new Set([...code, ...named, ...versions])].sort(idCompare).filter((value) => {
    const artifact = index.artifacts.has(value) ? artifactRef(value) : null;
    if (!artifact && !index.owners.has(value) && !index.moves.has(value)) return false;
    const outcome = resolveReference(index, artifact ?? { producer: value });
    return outcome.problem || outcome.producers.some((id) => !depends.includes(id));
  });
}

/** Resolve all check requirements for one node or gate, retaining check numbers and exact references. */
export function checkReferences(index, items, depends, idPattern) {
  return items.flatMap((item, offset) => {
    const check = offset + 1;
    if (!Object.hasOwn(item, 'requires')) {
      return legacyReferences(index, item, depends).map((reference) => ({ check, reference, legacy: true }));
    }
    const malformed = malformedRequirements(item, idPattern).map((field) => ({
      check, reference: field, failure: 'malformed-requirement', problem: `malformed ${field}; use an exact producer ID or artifact version`, path: [`check ${check}`, field],
    }));
    const declared = Array.isArray(item.requires) ? item.requires.filter((ref) => validRequirements([ref], idPattern)) : [];
    return [...malformed, ...declared.map((ref) => ({ check, reference: ref.producer ?? artifactKey(ref), ...resolveReference(index, ref) }))];
  });
}

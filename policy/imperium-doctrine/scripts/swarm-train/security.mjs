// What the markers of a run say of security: which forests hold security code, which findings of an auditor are still open,
// and what an audit covers. The record, the joined states for root and the resume answer from here, so they agree.
import { readEvents, readKind, sameCommit, slug } from './state.mjs';

/** The findings of a reading that count, with the ids the workflow gives them. */
export const findingsOf = (marker, key = marker.id) => (marker?.findings || []).filter((x) => x?.scenario?.trim() && x.where)
  .map((x, i) => ({ ...x, id: `${key}-${i + 1}` }));
export const criticKey = (review) => `critic-${slug(review.id)}-${slug(review.sha.slice(0, 7))}`;

/** `before`: only what was recorded until then, for a joined state that is older than the newest markers. */
export function securityOf(state, before = '9') {
  const early = (kind) => readKind(state, kind).filter((entry) => !entry.at || entry.at <= before);
  const built = readKind(state, 'built');
  const reviews = [...readKind(state, 'review-before'), ...readKind(state, 'review')];
  const readings = readKind(state, 'finding');
  const fixes = early('fixed');
  const fixed = new Set(fixes.map((entry) => slug(entry.id)));
  const verdicts = new Map(readKind(state, 'verdict').map((entry) => [slug(entry.id), entry.verdict]));
  const settled = (x) => fixed.has(slug(x.id)) || verdicts.get(slug(x.id)) === 'refuted';

  const forests = new Map(reviews.flatMap((review) => findingsOf(review, criticKey(review)).map((x) => [slug(x.id), review.id])));
  for (const reading of readings) for (const x of findingsOf(reading)) if (x.forest) forests.set(slug(x.id), x.forest);
  // Ids of open checks and refused files carry the forest: acceptance-<forest>-<n>, path-<forest>-<n>.
  const forestOf = (id) => forests.get(slug(id)) || built.find((entry) => new RegExp(`^(acceptance|path|ended)-${slug(entry.id)}-\\d+$`).test(slug(id)))?.id || '';

  // A marker that does not say it counts as yes.
  const repaired = fixes.filter((entry) => entry.security !== 'no');
  const secure = new Set([
    ...built.filter((entry) => entry.security === 'yes').map((entry) => entry.id),
    ...reviews.filter((entry) => entry.securityTouched).map((entry) => entry.id),
    ...readings.filter((entry) => entry.securityTouched).flatMap((entry) => entry.securityForests || []),
    ...repaired.map((entry) => forestOf(entry.id)).filter(Boolean),
  ]);
  const areaOf = (id) => built.find((entry) => entry.id === id)?.area || '';
  const covers = (sha) => {
    const areas = readings.filter((entry) => entry.area && entry.coveredAll !== false && sameCommit(entry.sha, sha)).map((entry) => entry.area);
    return (area) => areas.includes('changes') || (Boolean(area) && areas.includes(area));
  };
  return {
    secure, areaOf, covers,
    /** Findings of an auditor that nobody fixed or refuted; `real` alone settles nothing. */
    openAudits: readings.filter((entry) => entry.area).flatMap((entry) => findingsOf(entry)).filter((x) => !settled(x)),
    /** Security code no forest of these joins answers for: a repair without a built forest, a reading that names none or an absent one. */
    loose: (joined) => [...repaired.filter((entry) => !built.some((mark) => mark.id === forestOf(entry.id))),
      ...readings.filter((entry) => entry.securityTouched && !(entry.securityForests?.length && entry.securityForests.every((id) => joined.has(id))))],
  };
}

/** Every forest that some of these joins hold, also one that a merger did not name and Git found. */
export function joinedForests(state, joins) {
  const found = readEvents(state).filter((event) => event.kind === 'contained' && joins.some((entry) => sameCommit(entry.sha, event.head)));
  return new Set([...joins.flatMap((entry) => entry.merged || []), ...found.flatMap((event) => event.ids || [])]);
}

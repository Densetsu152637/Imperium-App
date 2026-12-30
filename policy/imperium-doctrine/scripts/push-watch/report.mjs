// The push log as text for the owner's decision whether strict rules should be switched on.
import { FOLLOWED_DEFAULT_UNKNOWN } from './hook/rules.mjs';

const SHOWN = 100;
const REASONS = Object.freeze({
  'deletes-a-ref': 'deletes a branch or tag',
  tag: 'pushes a tag',
  'not-a-branch': 'neither a branch nor a tag',
  'protected-branch': 'goes to a protected or default branch',
  'not-a-fast-forward': 'rewrites pushed commits',
  'old-commit-missing': 'replaces a commit this copy does not have',
  'history-not-compared': 'the history could not be compared',
  'default-branch-unknown': 'may be the default branch, which is not known here',
  [FOLLOWED_DEFAULT_UNKNOWN]: 'the branch this copy follows; it may be the default branch, which is not known here',
});

const printable = (value) => String(value).replace(/[\u0000-\u001f\u007f-\u009f]/g, '?');
const plural = (count, word) => `${count} ${word}${count === 1 ? '' : 'es'}`;

function countBy(items, keyOf) {
  const counts = new Map();
  for (const item of items) counts.set(keyOf(item), (counts.get(keyOf(item)) ?? 0) + 1);
  return [...counts].sort((a, b) => b[1] - a[1]);
}

const refLine = ({ ref, kind, reason }) => `    ${printable(ref)}: ${printable(kind)}, ${REASONS[reason] ?? printable(reason)}`;

const isRefused = ({ strict }) => strict === 'refuse';
const isUncertain = ({ strict, reason }) => strict === 'pass' && reason === FOLLOWED_DEFAULT_UNKNOWN;

function pushLines(push, refs, hidden) {
  const grant = push.grant === 'matched' ? ' (a grant would have let it pass)' : '';
  return [
    `  ${printable(push.time)}  ${printable(push.repository)} -> ${printable(push.remote)}${grant}`,
    ...refs.map(refLine),
    ...(hidden > 0 ? [`    and ${hidden} more`] : []),
  ];
}

function refusedLines(push) {
  const refs = push.refs.filter(isRefused);
  return pushLines(push, refs, push.refusedCount - refs.length);
}

const uncertainLines = (push) => pushLines(push, push.refs.filter(isUncertain), 0);

/** A titled list of pushes, or nothing when there are none. */
function section(title, pushes, linesOf, all) {
  if (!pushes.length) return [];
  const listed = all ? pushes : pushes.slice(-SHOWN);
  return [
    '',
    title,
    ...(listed.length < pushes.length ? [`  the newest ${listed.length} of ${pushes.length}; --all lists every one`] : []),
    ...listed.flatMap(linesOf),
  ];
}

/**
 * @param {{records: object[], unreadable: number}} log
 * @param {boolean} all list every such push instead of the newest
 */
export function renderReport({ records, unreadable }, all) {
  const broken = unreadable ? [`${unreadable} log lines could not be read.`] : [];
  if (!records.length) return ['No push has been logged yet.', ...broken].join('\n');
  const refused = records.filter(isRefused);
  const uncertain = records.filter((record) => !isRefused(record) && record.refs.some(isUncertain));
  const refs = records.flatMap((record) => record.refs);
  return [
    `${plural(records.length, 'push')} logged from ${printable(records[0].time)} to ${printable(records.at(-1).time)}.`,
    `Strict rules would have refused ${refused.length}, of which a grant would have covered ${refused.filter(({ grant }) => grant === 'matched').length}.`,
    ...(uncertain.length ? [`${plural(uncertain.length, 'push')} passed although ${uncertain.length === 1 ? 'it' : 'they'} may go to the default branch, which was not known there.`] : []),
    'This version only watches: none of them was refused.',
    ...broken,
    '',
    'Refs by kind:',
    ...countBy(refs, ({ kind }) => kind).map(([kind, count]) => `  ${count}  ${printable(kind)}`),
    ...(refused.length ? [
      '',
      'Refused refs by reason:',
      ...countBy(refs.filter(isRefused), ({ reason }) => reason)
        .map(([reason, count]) => `  ${count}  ${REASONS[reason] ?? printable(reason)}`),
    ] : []),
    ...section('Pushes that strict rules would have refused:', refused, refusedLines, all),
    ...section('Pushes that passed but may have gone to the default branch:', uncertain, uncertainLines, all),
  ].join('\n');
}

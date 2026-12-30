// Everything about one item.
import { chainSteps } from './relations.mjs';
import { formatHash } from './filters.mjs';
import { el, itemLink, plural, refLink, repoNames, richText, statusTag, webLink } from './dom.mjs';

const LONG = 12;

const linked = (ctx, state, id, note) => {
  const item = ctx.index.byId.get(id);
  if (!item) return el('li', {}, id, ' (not in this plan)');
  return el('li', {}, statusTag(item.state), ' ', itemLink(item, state), note ? el('span', { class: 'note' }, ` ${note}`) : null);
};

const section = (title, ...children) => el('section', {}, el('h3', {}, title), ...children);
/** A list that folds when it is long, so the panel stays readable. */
const folded = (label, count, content) => (count > LONG ? el('details', {}, el('summary', {}, label), content) : [el('p', { class: 'sub' }, label), content]);

function facts(ctx, item) {
  const rows = [
    ['Repository', repoNames(ctx, item)], ['Group', item.group], ['Kind', item.kind], ['Size', item.size], ['Owner', item.owner],
    ['Security', item.security], ['Also known as', item.aliases.join(', ')], ['Paths', item.paths.join(', ')],
    ['Plan row', item.source && webLink(item.source, 'Open the source')],
  ].filter(([, v]) => v);
  return el('dl', {}, rows.map(([k, v]) => [el('dt', {}, k), el('dd', {}, v)]));
}

function statusLines(ctx, item) {
  const gates = item.gates.map((id) => ctx.data.gates.find((g) => g.id === id)).filter(Boolean);
  const byGate = (id) => item.waits.filter((w) => w.gate === id).length;
  const gateText = (g) => `Held by the open gate ${g.id}${g.title && g.title !== g.id ? ` (${g.title})` : ''}. ${byGate(g.id) ? `The gate brings ${plural(byGate(g.id), 'more open item')}.` : 'Somebody has to close it.'}`;
  return [
    el('p', { class: 'state-line' }, statusTag(item.state), ` The plan says “${item.status}”.`),
    item.blocked && el('p', { class: 'reason' }, `Blocked: ${item.blocked}`),
    item.reason && el('p', { class: 'reason' }, item.reason),
    item.state !== 'done' && gates.map((g) => el('p', { class: 'reason' }, gateText(g))),
  ];
}

function checks(item) {
  if (!item.checks.length) return section('Checks', el('p', { class: 'none' }, 'None written down.'));
  const done = item.checks.filter((c) => c.done).length;
  return section(`Checks: ${done} of ${item.checks.length} done`, el('ul', { class: 'checks' }, item.checks.map((c) => el('li', { class: c.done ? 'met' : null },
    el('b', {}, c.done ? 'Done' : 'Open'), el('span', {}, richText(c.text))))));
}

function references(item) {
  const refs = (list, kind) => el('ul', { class: 'refs' }, list.map((r) => el('li', {}, refLink(r, kind))));
  return [
    section('Pull requests', item.prs.length ? refs(item.prs, 'pull') : el('p', { class: 'none' }, 'None.')),
    item.issues.length ? section('Issues', refs(item.issues, 'issues')) : null,
  ];
}

/** What the item waits for: its own dependencies with the finished ones, what gates add, then the whole open chain in steps. */
function waitsSection(ctx, item, state) {
  const viaGate = item.waits.filter((w) => w.gate !== null);
  const steps = chainSteps(ctx.index, item.id);
  const total = steps.flat().length;
  const direct = [...item.depends.map((id) => (item.outside?.[id] ? el('li', {}, item.outside[id].text) : linked(ctx, state, id))), ...viaGate.map((w) => linked(ctx, state, w.id, `through gate ${w.gate}`))];
  const open = item.waits.length;
  return section('Waits for', direct.length ? [el('p', { class: 'sub' }, `Directly: ${plural(direct.length, 'item')}, ${open} still open`), el('ul', { class: 'links' }, direct)] : el('p', { class: 'none' }, 'No other item.'),
    total > 0 && folded(`Must finish first: ${plural(total, 'open item')} in ${plural(steps.length, 'step')}`, total,
      el('ol', { class: 'steps' }, steps.map((ids) => el('li', {}, el('ul', { class: 'links' }, ids.map((id) => linked(ctx, state, id))))))));
}

function holdsSection(ctx, item, state) {
  const direct = ctx.index.holders(item.id);
  const all = ctx.index.allHolders(item.id);
  const later = all.filter((id) => !direct.some((l) => l.id === id));
  const list = (ids) => el('ul', { class: 'links' }, ids);
  if (!all.length) return section('Holds up', el('p', { class: 'none' }, 'No open item.'));
  return section('Holds up', folded(`Directly: ${plural(direct.length, 'open item')}`, direct.length, list(direct.map((l) => linked(ctx, state, l.id, l.gate && `through gate ${l.gate}`)))),
    later.length ? folded(`Through those: ${later.length} more, ${all.length} in total`, later.length, list(later.map((id) => linked(ctx, state, id)))) : null);
}

/** The panel's content for the item in the page state. */
export function itemPanel(ctx, state) {
  const close = el('a', { class: 'close', href: formatHash({ ...state, item: '' }) }, 'Close');
  const item = ctx.index.byId.get(state.item);
  if (!item) return [el('div', { class: 'panel-head' }, el('h2', { tabindex: '-1' }, `No item ${state.item} in this page`), close)];
  const drawing = state.view === 'graph' ? null : el('a', { href: formatHash({ ...state, view: 'graph' }) }, 'Draw it with its neighbours');
  return [
    el('div', { class: 'panel-head' }, el('h2', { tabindex: '-1' }, el('span', { class: 'id' }, item.id), ' ', item.title), close),
    statusLines(ctx, item), drawing && el('p', {}, drawing),
    waitsSection(ctx, item, state), holdsSection(ctx, item, state), checks(item), references(item),
    item.notes.trim() ? section('Notes', el('div', { class: 'prose' }, richText(item.notes))) : null,
    section('Details', facts(ctx, item)),
  ];
}

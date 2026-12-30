// The main list, and the view of what a repository waits for in other repositories.
import { DEFAULTS, NO_REPO, OPEN_STATES, STATE_KEYS, filterItems, formatHash, inRepo, stateLabel } from './filters.mjs';
import { crosses, waitsElsewhere, waitsMatching, waitsUnplaced } from './relations.mjs';
import { el, itemLink, plural, repoNames, statusTag } from './dom.mjs';

const FIRST_ROWS = 200;

/** What an item waits for, in a few words. */
export function waitsText(ctx, item) {
  if (item.state === 'done') return '';
  const outside = item.outside ?? {};
  if (item.depends.some((id) => !ctx.index.byId.has(id) && !outside[id])) return 'an item that is not in this plan';
  if (!item.waits.length && Object.values(outside).some((o) => !o.done)) return 'an item in another plan';
  if (!item.waits.length) return item.gates.length ? 'an open gate' : 'nothing';
  const elsewhere = item.waits.filter((w) => crosses(item, ctx.index.byId.get(w.id))).length;
  return `${plural(item.waits.length, 'item')}${elsewhere ? `, ${elsewhere} elsewhere` : ''}`;
}

/** The first rows of a long table, with a button for the rest. */
function table(columns, rows, toRow) {
  const body = el('tbody', {}, rows.slice(0, FIRST_ROWS).map(toRow));
  const more = rows.length > FIRST_ROWS && el('button', { type: 'button', class: 'more', onclick: (e) => {
    body.append(...rows.slice(FIRST_ROWS).map(toRow));
    body.rows[FIRST_ROWS].querySelector('a')?.focus();
    e.target.remove();
  } }, `Show the other ${rows.length - FIRST_ROWS}`);
  return [el('table', { class: 'items' }, el('thead', {}, el('tr', {}, columns.map((c) => el('th', { scope: 'col' }, c)))), body), more];
}

const td = (name, ...children) => el('td', { class: name }, ...children);
const empty = (text, action) => el('div', { class: 'empty' }, el('p', {}, text), action);
const clearLink = (state) => el('a', { href: formatHash({ ...DEFAULTS, view: state.view, states: STATE_KEYS }) }, 'Show every item');

function heading(ctx, state, n) {
  const where = state.repo ? ` in ${ctx.repoLabel.get(state.repo) ?? state.repo}` : '';
  const names = state.states.length === 1 && state.states[0] === 'ready' ? `${plural(n, 'item')}${where} can start now`
    : state.states.length === 1 ? `${plural(n, 'item')}${where}: ${stateLabel(state.states[0]).toLowerCase()}`
      : state.states.length === OPEN_STATES.length && !state.states.includes('done') ? `${plural(n, 'open item')}${where}` : `${plural(n, 'item')}${where}`;
  return el('div', { class: 'view-head' }, el('h2', {}, names), el('p', {}, 'Sorted by how many open items each one holds up, directly, through others or through an open gate.'));
}

/** The matching items as a table, most held up first. */
export function listView(ctx, state) {
  if (!ctx.data.items.length) return [empty('This plan has no items yet. Add one with the plan tool’s add command, then make this page again.')];
  const items = filterItems(ctx.data.items, state);
  if (!items.length) return [heading(ctx, state, 0), empty('No item matches these filters.', clearLink(state))];
  return [heading(ctx, state, items.length), table(['Holds up', 'Item', 'Status', 'Repository', 'Waits for'], items, (i) => el('tr', { 'data-row': i.id },
    td('holds', el('b', {}, String(i.holds)), el('span', { class: 'unit' }, ' held up')),
    td('item', itemLink(i, state)), td('state', statusTag(i.state)), td('repo', repoNames(ctx, i)),
    td('waits', waitsText(ctx, i) && el('span', { class: 'unit' }, 'waits for '), waitsText(ctx, i))))];
}

/** Without a repository chosen: for each one, how much of it waits for which others. */
function waitsSummary(ctx, state) {
  const rows = ctx.repoRows.map((r) => ({ r, found: waitsElsewhere(ctx.index, r.id) })).filter((x) => x.found.length)
    .map(({ r, found }) => ({ r, found, mine: new Set(found.flatMap((w) => w.direct)).size }))
    .sort((a, b) => b.found.length - a.found.length || (a.r.id < b.r.id ? -1 : 1));
  const others = (r, found) => ctx.repoRows.filter((o) => o.id !== r.id).map((o) => ({ o, n: found.filter((w) => inRepo(w.item, o.id)).length }))
    .filter((x) => x.n).sort((a, b) => b.n - a.n).map((x) => `${x.o.label} ${x.n}`).join(', ');
  const head = el('div', { class: 'view-head' }, el('h2', {}, 'What each repository waits for elsewhere'), el('p', {}, 'Choose a repository to see the items. An item that belongs to two repositories counts for both.'));
  if (!rows.length) return [head, empty('No open item waits for another repository.')];
  return [head, table(['Repository', 'Its items that wait', 'Items waited for', 'Where they are'], rows, ({ r, found, mine }) => el('tr', {},
    td('item', el('a', { class: 'item-link', href: formatHash({ ...state, repo: r.id }) }, r.label)),
    td('number', String(mine), el('span', { class: 'unit' }, ' of its items wait')), td('number', String(found.length), el('span', { class: 'unit' }, ' items waited for')), td('where', others(r, found))))];
}

/** What the chosen repository waits for in other repositories; the other filters narrow the items waited for. */
export function waitsView(ctx, state) {
  if (!state.repo) return waitsSummary(ctx, state);
  if (state.repo === NO_REPO) return [el('div', { class: 'view-head' }, el('h2', {}, 'These items name no repository')), empty('What they wait for cannot be sorted into their own and other repositories.', el('a', { href: formatHash({ ...state, repo: '', item: '' }) }, 'All repositories'))];
  const name = ctx.repoLabel.get(state.repo) ?? state.repo;
  const found = waitsMatching(ctx.index, state);
  const mine = new Set(found.flatMap((w) => w.direct)).size;
  const unplaced = waitsUnplaced(ctx.index, state.repo).length;
  const back = el('a', { href: formatHash({ ...state, repo: '', item: '' }) }, 'All repositories');
  const head = el('div', { class: 'view-head' },
    el('h2', {}, `${name} waits for ${plural(found.length, 'item')} elsewhere`),
    el('p', {}, found.length ? `${plural(mine, 'item')} of ${name} wait for them directly. Sorted by how many of its open items each one holds up. ` : '',
      unplaced ? `It also waits for ${plural(unplaced, 'item')} that ${unplaced === 1 ? 'names' : 'name'} no repository. ` : '', back));
  if (!found.length) return [head, empty(`No open item of ${name} waits for another repository under these filters.`, clearLink(state))];
  return [head, table(['Holds up here', 'Item waited for', 'Status', 'Repository', 'Waiting directly'], found, ({ item, direct, total }) => el('tr', { 'data-row': item.id },
    td('holds', el('b', {}, String(total)), el('span', { class: 'unit' }, ' held up here')), td('item', itemLink(item, state)),
    td('state', statusTag(item.state)), td('repo', repoNames(ctx, item)),
    td('waits', el('span', { class: 'unit' }, 'for '), direct.slice(0, 4).map((id, i) => [i ? ', ' : '', el('a', { href: formatHash({ ...state, item: id }), title: ctx.index.byId.get(id).title }, id)]), direct.length > 4 ? ` and ${direct.length - 4} more` : '')))];
}

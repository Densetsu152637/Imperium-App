// The overview table and the filter controls.
import { DEFAULTS, NO_REPO, OPEN_STATES, STATES, STATE_KEYS, countByRepo, formatHash, toggleState } from './filters.mjs';
import { el, plural } from './dom.mjs';

/** Per repository, how many items have each status. Every number is a link that sets the filter. */
export function overviewTable(ctx, state) {
  const link = (row, states, view, text, label) => {
    const target = { ...DEFAULTS, view, repo: row.id, states };
    const href = formatHash(target);
    const here = href === formatHash({ ...state, item: '', depth: DEFAULTS.depth });
    return el('a', { href, 'aria-label': label, title: row.id || null, 'aria-current': here ? 'true' : null }, text);
  };
  // A status means nothing to the waiting view's question, so a number leads from there to the list.
  const numbersView = state.view === 'waits' ? 'list' : state.view;
  const cell = (row, s) => {
    const n = row.counts[s.key];
    return el('td', {}, n ? link(row, [s.key], numbersView, String(n), `${row.label}: ${n} ${s.label.toLowerCase()}`) : el('span', { class: 'zero' }, '0'));
  };
  return el('table', { class: 'overview' },
    el('thead', {}, el('tr', {}, el('th', { scope: 'col' }, 'Repository'), STATES.map((s) => el('th', { scope: 'col' }, s.label)))),
    el('tbody', {}, countByRepo(ctx.data.items, ctx.data.repos).map((row) => el('tr', { class: state.repo === row.id ? 'selected' : null },
      el('th', { scope: 'row' }, link(row, OPEN_STATES, state.view, row.label, `${row.label}: open items`)), STATES.map((s) => cell(row, s))))));
}

function select(id, label, options, value, onChange) {
  const known = options.some((o) => o.id === value);
  const all = known ? options : [...options, { id: value, label: `${value} (not in this plan)` }];
  return el('div', { class: 'field' }, el('label', { for: id }, label),
    el('select', { id, onchange: (e) => onChange(e.target.value) }, all.map((o) => el('option', { value: o.id, selected: o.id === value }, o.label))));
}

/** The repository, group and status controls. The search box is kept apart, because it must survive a redraw while typing. */
export function filterControls(ctx, state, go) {
  const repos = [{ id: '', label: 'All repositories' }, ...ctx.data.repos, ...(ctx.data.items.some((i) => !i.repos.length) ? [{ id: NO_REPO, label: 'No repository' }] : [])];
  const groups = [{ id: '', label: 'All groups' }, ...ctx.data.groups.map((g) => ({ id: g.id, label: g.title === g.id ? g.id : `${g.id}: ${g.title}` }))];
  const chip = (s) => el('button', { type: 'button', class: 'chip', id: `state-${s.key}`, 'aria-pressed': String(state.states.includes(s.key)),
    onclick: () => go({ ...state, states: toggleState(state.states, s.key) }) }, s.label);
  const filtered = state.repo || state.group || state.q || formatHash({ ...DEFAULTS, states: state.states }) !== '#';
  return [
    select('repo', 'Repository', repos, state.repo, (repo) => go({ ...state, repo })),
    select('group', 'Group', groups, state.group, (group) => go({ ...state, group })),
    el('div', { class: 'chips', role: 'group', 'aria-label': 'Status' }, STATES.map(chip)),
    el('button', { type: 'button', id: 'clear', disabled: !filtered, onclick: () => go({ ...DEFAULTS, view: state.view, item: state.item }) }, 'Clear filters'),
  ];
}

/** The page's questions as links. They keep the repository, group and search filters. */
export function questionNav(ctx, state) {
  const entry = (label, count, target) => {
    const next = { ...state, item: '', ...target };
    const here = state.view === next.view && (state.view !== 'list' || formatHash({ ...state, item: '' }) === formatHash(next));
    return el('a', { href: formatHash(next), 'aria-current': here ? 'page' : null }, label, count === null ? null : el('span', { class: 'count' }, String(count)));
  };
  const count = (states) => ctx.count({ ...state, states });
  return [
    entry('Holds up the most', null, { view: 'list', states: OPEN_STATES }),
    entry('Can start now', count(['ready']), { view: 'list', states: ['ready'] }),
    entry('Waits for other repositories', null, { view: 'waits', states: OPEN_STATES }),
    entry('Everything', count(STATE_KEYS), { view: 'list', states: STATE_KEYS }),
    entry('Drawing', null, { view: 'graph' }),
  ];
}

/** Title line and remarks about the plan. */
export function pageHeader({ title, items, madeAt, madeFrom, notices }) {
  const made = [madeAt && `made ${madeAt}`, madeFrom && `from revision ${madeFrom}`].filter(Boolean).join(' ');
  return [
    el('h1', {}, title),
    el('p', { class: 'made' }, [plural(items.length, 'item'), made].filter(Boolean).join(', ')),
    notices.map((n) => el('p', { class: 'notice' }, n)),
  ];
}

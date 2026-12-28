// Starts the page: reads the plan data, keeps the address and the screen in step, and handles the keyboard.
import { countByRepo, filterItems, formatHash, parseHash } from './filters.mjs';
import { buildIndex } from './relations.mjs';
import { el } from './dom.mjs';
import { filterControls, overviewTable, pageHeader, questionNav } from './overview.mjs';
import { listView, waitsView } from './list.mjs';
import { itemPanel } from './panel.mjs';
import { drawingView } from './drawing.mjs';

const VIEW_CONTENT = { list: listView, waits: waitsView, graph: drawingView };

function makeContext(data) {
  const repoRows = countByRepo(data.items, data.repos).slice(1);
  return {
    data, index: buildIndex(data.items), repoRows, repoLabel: new Map(repoRows.map((r) => [r.id, r.label])),
    count: (state) => filterItems(data.items, state).length,
  };
}

/** The fixed frame; only the content of its parts changes. */
function frame(data) {
  const parts = {
    overview: el('div', { class: 'overview-wrap' }), nav: el('nav', { 'aria-label': 'Questions' }), controls: el('div', { class: 'controls' }),
    search: el('input', { id: 'q', type: 'search', placeholder: 'ID or words in the title', autocomplete: 'off', spellcheck: 'false' }),
    main: el('main', { tabindex: '-1' }), panel: el('aside', { 'aria-label': 'Item' }), live: el('p', { class: 'sr', role: 'status' }),
  };
  const details = el('details', { class: 'side', open: !matchMedia('(max-width: 760px)').matches }, el('summary', {}, 'Overview by repository'), parts.overview);
  // Only a narrow screen shows this button; there the controls stay folded so that the list is in sight.
  const toggle = el('button', { type: 'button', class: 'toggle', 'aria-expanded': 'false', onclick: () => {
    const open = filters.classList.toggle('open');
    toggle.setAttribute('aria-expanded', String(open));
  } }, 'Filters');
  const filters = el('div', { class: 'filters', role: 'search' }, el('div', { class: 'field search' }, el('label', { for: 'q' }, 'Search'), parts.search), toggle, parts.controls);
  const keys = el('p', { class: 'hint keys' }, 'Keys: / searches, up and down move through the list, Enter opens an item, Esc closes it.');
  const root = el('div', { class: 'page' }, el('header', {}, pageHeader(data)), details, el('div', { class: 'work' }, parts.nav, filters, el('div', { class: 'columns' }, parts.main, parts.panel), keys), parts.live);
  return { root, ...parts };
}

/** Replace the content of a part whose controls keep their order, and keep the focus on the same control. */
function redraw(part, children) {
  const controls = () => [...part.querySelectorAll('a, button, select')];
  const focused = controls().indexOf(document.activeElement);
  part.replaceChildren(...[children].flat(Infinity).filter(Boolean));
  if (focused >= 0) controls()[focused]?.focus({ preventScroll: true });
}

/** Replace the main view. Focus stays in it: on the same control of a redrawn drawing, else on the view itself. */
function redrawMain(main, children, sameDrawing) {
  const hadFocus = main.contains(document.activeElement);
  if (sameDrawing) redraw(main, children);
  else main.replaceChildren(...children.flat(Infinity).filter(Boolean));
  if (hadFocus && !main.contains(document.activeElement)) main.focus();
}

const linkTo = (part, id) => [...part.querySelectorAll('[data-item]')].find((a) => a.dataset.item === id);

function onKey(event, ui, state, go) {
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
  const typing = event.target.matches('input, select');
  if (event.key === '/' && !typing) {
    event.preventDefault();
    ui.search.focus();
    ui.search.select();
  } else if (event.key === 'Escape' && state.item) {
    event.preventDefault();
    go({ ...state, item: '' });
  } else if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && (ui.main.contains(event.target) || event.target === ui.search)) {
    const links = [...ui.main.querySelectorAll('tbody .item-link')];
    const next = links[links.indexOf(document.activeElement) + (event.key === 'ArrowDown' ? 1 : -1)];
    if (!links.length) return;
    event.preventDefault();
    next?.focus();
  }
}

/** Entry point, called once by the page's code. */
export function start(doc) {
  const ctx = makeContext(JSON.parse(doc.getElementById('plan-data').textContent));
  const ui = frame(ctx.data);
  doc.getElementById('app').replaceChildren(ui.root);
  let shown = null;
  let state = parseHash(location.hash);

  const show = () => {
    const before = shown;
    shown = state;
    const withoutItem = (s) => formatHash({ ...s, item: '' });
    const filtersChanged = !before || withoutItem(before) !== withoutItem(state);
    if (ui.search.value !== state.q) ui.search.value = state.q;
    redraw(ui.overview, overviewTable(ctx, state));
    redraw(ui.nav, questionNav(ctx, state));
    redraw(ui.controls, filterControls(ctx, state, go));
    // Opening an item leaves the list alone, so its scroll position and focus stay.
    if (filtersChanged || state.view === 'graph') {
      redrawMain(ui.main, VIEW_CONTENT[state.view](ctx, state), before?.view === 'graph' && state.view === 'graph');
    }
    ui.main.querySelectorAll('[data-row]').forEach((r) => r.classList.toggle('selected', r.dataset.row === state.item));
    ui.root.classList.toggle('with-item', Boolean(state.item));
    ui.root.dataset.view = state.view;
    ui.panel.hidden = !state.item;
    ui.panel.replaceChildren(...(state.item ? itemPanel(ctx, state).flat(Infinity).filter(Boolean) : []));
    if (filtersChanged) ui.live.textContent = ui.main.querySelector('h2')?.textContent ?? '';
    moveFocus(before);
  };

  const moveFocus = (before) => {
    if (!before || before.item === state.item) return;
    ui.panel.scrollTop = 0;
    if (state.view === 'graph') linkTo(ui.main, state.item || before.item)?.focus({ preventScroll: true });
    else if (state.item) ui.panel.querySelector('h2').focus();
    else (linkTo(ui.main, before.item) ?? ui.main).focus();
  };

  /** Show a state and put it in the address; replace the entry while typing, so Back does not step through letters. */
  function go(next, { replace = false } = {}) {
    const hash = formatHash(next);
    if (hash === formatHash(state)) return;
    if (!replace) location.hash = hash; // hashchange shows it
    else {
      history.replaceState(null, '', hash);
      state = next;
      show();
    }
  }

  addEventListener('hashchange', () => {
    state = parseHash(location.hash);
    show();
  });
  ui.search.addEventListener('input', () => go({ ...state, q: ui.search.value }, { replace: true }));
  doc.addEventListener('keydown', (e) => onKey(e, ui, state, go));
  show();
}

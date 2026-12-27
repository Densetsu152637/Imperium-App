// The drawing of a readable part of the graph, with pan and zoom.
import { MAX_DEPTH, filterItems, formatHash, stateLabel } from './filters.mjs';
import { NODE, layoutGraph } from './layout.mjs';
import { linksAmong, neighbourhood } from './relations.mjs';
import { el, plural, repoNames, svgEl } from './dom.mjs';

/** The most items one drawing shows. Above it the page says so and offers narrower choices. */
export const DRAW_LIMIT = 60;
const ZOOM = { min: 0.25, max: 2.5, step: 1.25 };
const cut = (text, n) => ([...text].length > n ? `${[...text].slice(0, n - 1).join('')}…` : text);

function nodeBox(ctx, item, { x, y }, state) {
  const selected = item.id === state.item;
  const name = `${item.id}: ${item.title}. ${stateLabel(item.state)}. ${repoNames(ctx, item)}.`;
  // A nested svg clips its content, so a long or wide title cannot leave its box.
  return svgEl('svg', { x, y, width: NODE.width, height: NODE.height },
    svgEl('a', { href: formatHash({ ...state, item: item.id }), 'data-item': item.id, class: `node ${item.state}${selected ? ' selected' : ''}`, 'aria-label': name, 'aria-current': selected ? 'true' : null },
      svgEl('title', {}, name),
      svgEl('rect', { class: 'box', x: 1.5, y: 1.5, width: NODE.width - 3, height: NODE.height - 3, rx: 4 }),
      svgEl('rect', { class: 'edge-mark', x: 1.5, y: 1.5, width: 5, height: NODE.height - 3 }),
      svgEl('text', { x: 14, y: 19, class: 'id' }, cut(item.id, 28)),
      svgEl('text', { x: 14, y: 37 }, cut(item.title, 30)),
      svgEl('text', { x: 14, y: 55, class: 'small' }, `${stateLabel(item.state)} · ${cut(repoNames(ctx, item), 19)}`)));
}

/** A link as curves between columns and straight lines along the free lanes, ending just before the item that waits. */
function linkPath(link, points) {
  const steps = points.slice(1).map(([x, y], i) => {
    const [px, py] = points[i];
    const end = i === points.length - 2 ? x - 3 : x;
    if (i % 2 === 1) return `L${x} ${y}`;
    const bend = (x - px) / 2;
    return `C${px + bend} ${py} ${x - bend} ${y} ${end} ${y}`;
  });
  return svgEl('path', { class: `link${link.cross ? ' cross' : ''}${link.gate ? ' gate' : ''}`, 'marker-end': `url(#${link.cross ? 'tip-cross' : 'tip'})`,
    d: `M${points[0].join(' ')} ${steps.join(' ')}` });
}

const tip = (id) => svgEl('marker', { id, viewBox: '0 0 8 8', refX: 7, refY: 4, markerWidth: 8, markerHeight: 8, markerUnits: 'userSpaceOnUse', orient: 'auto' }, svgEl('path', { d: 'M0 0 L8 4 L0 8 z' }));

/** Pan by dragging or arrow keys, zoom by buttons, + and -, or Ctrl and the wheel. Returns the controls. */
function panZoom(svg, size, focus) {
  let view = { x: 0, y: 0, scale: 1 };
  const box = () => ({ w: svg.clientWidth || 800, h: svg.clientHeight || 500 });
  const show = (next) => {
    view = next;
    svg.setAttribute('viewBox', `${view.x} ${view.y} ${box().w / view.scale} ${box().h / view.scale}`);
  };
  const zoom = (factor, px = box().w / 2, py = box().h / 2) => {
    const scale = Math.min(ZOOM.max, Math.max(ZOOM.min, view.scale * factor));
    show({ scale, x: view.x + px / view.scale - px / scale, y: view.y + py / view.scale - py / scale });
  };
  const fitScale = () => Math.min(1, box().w / size.width, box().h / size.height);
  const centre = (x, y, scale) => show({ scale, x: x - box().w / scale / 2, y: y - box().h / scale / 2 });
  const fit = () => centre(size.width / 2, size.height / 2, Math.max(ZOOM.min, fitScale()));
  // Start readable: the whole drawing when its text stays legible, else near the selected item or the left edge, without
  // showing empty space that the drawing could fill.
  const first = () => {
    if (fitScale() >= 0.7) return fit();
    const scale = 0.85;
    const start = (length, shown, middle) => (length <= shown ? (length - shown) / 2 : Math.min(length - shown, Math.max(0, middle - shown / 2)));
    const at = focus ?? { x: 0, y: size.height / 2 };
    return show({ scale, x: start(size.width, box().w / scale, at.x + NODE.width / 2), y: start(size.height, box().h / scale, at.y + NODE.height / 2) });
  };
  let drag = null;
  svg.addEventListener('pointerdown', (e) => { if (e.button === 0) drag = { x: e.clientX, y: e.clientY, view, moved: false }; });
  svg.addEventListener('pointermove', (e) => {
    if (!drag) return;
    const [dx, dy] = [e.clientX - drag.x, e.clientY - drag.y];
    if (!drag.moved && Math.hypot(dx, dy) < 5) return;
    if (!drag.moved) svg.setPointerCapture(e.pointerId);
    drag.moved = true;
    show({ ...drag.view, x: drag.view.x - dx / view.scale, y: drag.view.y - dy / view.scale });
  });
  let suppress = false;
  const end = () => { suppress = Boolean(drag?.moved); drag = null; setTimeout(() => { suppress = false; }, 0); };
  svg.addEventListener('pointerup', end);
  svg.addEventListener('pointercancel', end);
  svg.addEventListener('click', (e) => { if (suppress) e.preventDefault(); }, true);
  svg.addEventListener('dragstart', (e) => e.preventDefault());
  svg.addEventListener('wheel', (e) => {
    if (!e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    const r = svg.getBoundingClientRect();
    zoom(e.deltaY < 0 ? 1.1 : 1 / 1.1, e.clientX - r.left, e.clientY - r.top);
  }, { passive: false });
  svg.addEventListener('keydown', (e) => {
    const step = 60 / view.scale;
    const moves = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] };
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (moves[e.key]) show({ ...view, x: view.x + moves[e.key][0], y: view.y + moves[e.key][1] });
    else if (e.key === '+' || e.key === '=') zoom(ZOOM.step);
    else if (e.key === '-') zoom(1 / ZOOM.step);
    else if (e.key === '0') fit();
    else return;
    e.preventDefault();
  });
  // Tabbing to a box outside the visible part brings it in.
  svg.addEventListener('focusin', (e) => {
    const target = e.target.closest?.('[data-item]')?.parentNode;
    if (!target || !e.target.matches(':focus-visible')) return;
    const [x, y] = [Number(target.getAttribute('x')), Number(target.getAttribute('y'))];
    const inside = x >= view.x && y >= view.y && x + NODE.width <= view.x + box().w / view.scale && y + NODE.height <= view.y + box().h / view.scale;
    if (!inside) centre(x + NODE.width / 2, y + NODE.height / 2, view.scale);
  });
  const button = (label, text, act) => el('button', { type: 'button', 'aria-label': label, onclick: act }, text);
  return { first, controls: [button('Zoom out', '−', () => zoom(1 / ZOOM.step)), button('Zoom in', '+', () => zoom(ZOOM.step)), button('Fit the whole drawing', 'Fit', fit)] };
}

const key = (cls, text) => el('li', {}, svgEl('svg', { width: 36, height: 10, 'aria-hidden': 'true' }, svgEl('path', { class: `link ${cls}`, d: 'M0 5 L36 5' })), text);
const legend = () => el('ul', { class: 'legend' }, el('li', {}, 'Left finishes first'), key('', 'same repository'), key('cross', 'to another repository'), key('gate', 'through a gate'));

function draw(ctx, state, ids) {
  const links = linksAmong(ctx.index, ids);
  const { width, height, at, paths } = layoutGraph(ids, links);
  const svg = svgEl('svg', { class: 'graph', role: 'group', tabindex: '0', 'aria-label': `Drawing of ${plural(ids.length, 'item')} and ${plural(links.length, 'link')}. Arrow keys move it, plus and minus zoom, 0 fits it.` },
    svgEl('defs', {}, tip('tip'), tip('tip-cross')),
    links.map((l, i) => linkPath(l, paths[i])), ids.map((id) => nodeBox(ctx, ctx.index.byId.get(id), at.get(id), state)));
  const { first, controls } = panZoom(svg, { width, height }, at.get(state.item));
  requestAnimationFrame(first);
  return [el('div', { class: 'graph-bar' }, controls, legend()), svg, el('p', { class: 'hint' }, 'Drag to move. Ctrl and the wheel zoom. Choose an item to see its neighbours.')];
}

const tooMany = (n, choices) => el('div', { class: 'empty' },
  el('p', {}, `${n} items are too many to read in one drawing; it shows up to ${DRAW_LIMIT}. Narrow it down:`), choices.length ? el('ul', { class: 'choices' }, choices.map((c) => el('li', {}, c))) : el('p', {}, 'Search, or open an item in the list and draw it with its neighbours.'));

function itemDrawing(ctx, state, item) {
  const size = (depth) => neighbourhood(ctx.index, item.id, depth).length;
  const depths = Array.from({ length: MAX_DEPTH }, (_, i) => i + 1);
  const depthLink = (d) => el('a', { href: formatHash({ ...state, depth: d }), 'aria-current': d === state.depth ? 'true' : null }, `${d} (${plural(size(d), 'item')})`);
  const head = el('div', { class: 'view-head' }, el('h2', {}, `${item.id} and its open neighbours`),
    el('p', { class: 'depths' }, 'Links away: ', depths.map((d) => [depthLink(d), ' ']), el('a', { href: formatHash({ ...state, item: '' }) }, 'Draw the filtered items instead')));
  const ids = neighbourhood(ctx.index, item.id, state.depth);
  if (ids.length <= DRAW_LIMIT) return [head, draw(ctx, state, ids)];
  return [head, tooMany(ids.length, depths.filter((d) => d < state.depth && size(d) <= DRAW_LIMIT).map((d) => el('a', { href: formatHash({ ...state, depth: d }) }, `${plural(d, 'link')} away: ${plural(size(d), 'item')}`)))];
}

/** Narrower filters that fit the limit: the largest groups and statuses among the matching items. */
function narrower(ctx, state, items) {
  const by = (keys, change, label) => keys.map((k) => ({ next: { ...state, ...change(k) }, label: label(k) }))
    .map((c) => ({ ...c, n: filterItems(items, c.next).length })).filter((c) => c.n > 0 && c.n <= DRAW_LIMIT && c.n < items.length);
  const choices = [
    ...by(state.states, (k) => ({ states: [k] }), (k) => `only ${stateLabel(k).toLowerCase()}`),
    ...(state.group ? [] : by(ctx.data.groups.map((g) => g.id), (id) => ({ group: id }), (id) => `group ${id}`)),
    ...(state.repo ? [] : by(ctx.data.repos.map((r) => r.id), (id) => ({ repo: id }), (id) => `repository ${ctx.repoLabel.get(id)}`)),
  ];
  return choices.sort((a, b) => b.n - a.n).slice(0, 12).map((c) => el('a', { href: formatHash(c.next) }, `${c.label}: ${plural(c.n, 'item')}`));
}

/** The drawing of the selected item's neighbourhood, or of the filtered items when none is selected. */
export function drawingView(ctx, state) {
  const item = ctx.index.byId.get(state.item);
  if (item) return itemDrawing(ctx, state, item);
  const items = filterItems(ctx.data.items, state);
  const head = el('div', { class: 'view-head' }, el('h2', {}, `Drawing of ${plural(items.length, 'filtered item')}`), el('p', {}, 'Only links between these items are drawn.'));
  if (!items.length) return [head, el('div', { class: 'empty' }, el('p', {}, 'No item matches these filters, so there is nothing to draw.'))];
  return [head, items.length <= DRAW_LIMIT ? draw(ctx, state, items.map((i) => i.id)) : tooMany(items.length, narrower(ctx, state, items))];
}

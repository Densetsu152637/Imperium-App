// The page's state: what the address says, which items match it and how they are counted. Pure.

export const STATES = [
  { key: 'active', label: 'Under way' },
  { key: 'ready', label: 'Ready' },
  { key: 'waiting', label: 'Waiting' },
  { key: 'blocked', label: 'Blocked' },
  { key: 'deferred', label: 'Deferred' },
  { key: 'done', label: 'Done' },
];
export const STATE_KEYS = STATES.map((s) => s.key);
export const OPEN_STATES = STATE_KEYS.filter((k) => k !== 'done');
export const VIEWS = ['list', 'waits', 'graph'];
/** The address value for items that name no repository. */
export const NO_REPO = '(none)';
export const MAX_DEPTH = 5;
export const DEFAULTS = { view: 'list', states: OPEN_STATES, repo: '', group: '', q: '', item: '', depth: 1 };

export const stateLabel = (key) => STATES.find((s) => s.key === key).label;
const sameStates = (a, b) => a.length === b.length && a.every((k) => b.includes(k));

function parseStates(text) {
  if (text === null) return OPEN_STATES;
  const keys = STATE_KEYS.filter((k) => text.split(',').includes(k));
  return keys.length ? keys : STATE_KEYS;
}

/** Read the page state from an address fragment. Anything it does not understand falls back to the default. */
export function parseHash(hash) {
  const p = new URLSearchParams(hash.replace(/^#/, ''));
  const depth = Number(p.get('depth'));
  return {
    view: VIEWS.includes(p.get('view')) ? p.get('view') : DEFAULTS.view,
    states: parseStates(p.get('state')),
    repo: p.get('repo') ?? '', group: p.get('group') ?? '', q: p.get('q') ?? '', item: p.get('item') ?? '',
    depth: Number.isInteger(depth) && depth >= 1 && depth <= MAX_DEPTH ? depth : DEFAULTS.depth,
  };
}

/** The address fragment for a page state; defaults are left out, so equal states have equal addresses. */
export function formatHash(state) {
  const p = new URLSearchParams();
  if (state.view !== DEFAULTS.view) p.set('view', state.view);
  if (sameStates(state.states, STATE_KEYS)) p.set('state', 'all');
  else if (!sameStates(state.states, OPEN_STATES)) p.set('state', STATE_KEYS.filter((k) => state.states.includes(k)).join(','));
  for (const k of ['repo', 'group', 'q', 'item']) if (state[k]) p.set(k, state[k]);
  if (state.depth !== DEFAULTS.depth) p.set('depth', String(state.depth));
  return `#${p}`;
}

/** Turn one status on or off. Turning the last one off shows every status again. */
export function toggleState(states, key) {
  const next = STATE_KEYS.filter((k) => (k === key ? !states.includes(k) : states.includes(k)));
  return next.length ? next : STATE_KEYS;
}

export const inRepo = (item, repo) => !repo || (repo === NO_REPO ? item.repos.length === 0 : item.repos.includes(repo));

/** A test for the group, status and search filters; the repository is separate because the views use it differently. */
export function itemFilter({ states, group, q }) {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  return (item) => {
    if (!states.includes(item.state) || (group && item.group !== group)) return false;
    const text = [item.id, item.title, ...item.aliases].join('\n').toLowerCase();
    return words.every((w) => text.includes(w));
  };
}

/** Items that match every filter, in the page's order (most open items held up first). */
export function filterItems(items, state) {
  const matches = itemFilter(state);
  return items.filter((i) => inRepo(i, state.repo) && matches(i));
}

/** Overview rows: the whole plan first, then each repository, then items without one. An item counts in each of its repositories. */
export function countByRepo(items, repos) {
  const count = (list) => Object.fromEntries(STATE_KEYS.map((k) => [k, list.filter((i) => i.state === k).length]));
  const none = items.filter((i) => i.repos.length === 0);
  return [
    { id: '', label: 'Whole plan', counts: count(items) },
    ...repos.map((r) => ({ ...r, counts: count(items.filter((i) => i.repos.includes(r.id))) })),
    ...(none.length ? [{ id: NO_REPO, label: 'No repository', counts: count(none) }] : []),
  ];
}

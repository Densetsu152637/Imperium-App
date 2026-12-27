// Element helpers. Text from the plan only ever becomes a text node or an attribute set as a value, never markup.
import { formatHash, stateLabel } from './filters.mjs';

function build(node, attrs, children) {
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith('on')) node.addEventListener(k.slice(2), v);
    else node.setAttribute(k, v === true ? '' : String(v));
  }
  node.append(...children.flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false));
  return node;
}

/** An HTML element: el('a', { href }, 'text', child). Lists are flattened; null and false are left out. */
export const el = (tag, attrs = {}, ...children) => build(document.createElement(tag), attrs, children);
/** An SVG element, as el. */
export const svgEl = (tag, attrs = {}, ...children) => build(document.createElementNS('http://www.w3.org/2000/svg', tag), attrs, children);

export const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** The address when it is a well-formed http or https address, else null. */
export function webUrl(text) {
  try {
    const url = new URL(text);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

/** A link that leaves the page, or plain text when the address is not http or https. */
export function webLink(address, text = address) {
  const href = webUrl(address);
  return href ? el('a', { href, target: '_blank', rel: 'noopener noreferrer' }, text) : el('span', {}, text);
}

/** Plan text with its bare web addresses as links; everything else stays text. */
export function richText(text) {
  return text.split(/(https?:\/\/[^\s<>()[\]"'`]+)/).map((part, i) => {
    if (i % 2 === 0) return part;
    const address = part.replace(/[.,;:!?]+$/, '');
    return [webLink(address), part.slice(address.length)];
  });
}

/** A pull request or issue reference as a GitHub link. */
export function refLink(ref, kind) {
  const [repo, number] = ref.split('#');
  if (repo.split('/').some((p) => /^\.+$/.test(p))) return el('span', {}, ref);
  return webLink(`https://github.com/${repo}/${kind}/${number}`, ref);
}

/** The status in words, with a tone that repeats it. */
export const statusTag = (state) => el('span', { class: `status ${state}` }, stateLabel(state));

/** A link to an item that keeps the filters of the current page state. */
export const itemLink = (item, state) => el('a', { class: 'item-link', href: formatHash({ ...state, item: item.id }), 'data-item': item.id },
  el('span', { class: 'id' }, item.id), ' ', el('span', { class: 'title' }, item.title));

/** The labels of an item's repositories as text. */
export const repoNames = (ctx, item) => item.repos.map((r) => ctx.repoLabel.get(r)).join(', ') || 'No repository';

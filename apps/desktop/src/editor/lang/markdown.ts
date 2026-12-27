// Hover and documentation Markdown from a server: the preview's parse and sanitiser (E5), then a
// tree of plain elements. No attribute, link or image survives, so nothing in it can run or load.

import type { ElementContent, RootContent } from "hast";

import { parseMarkdown } from "../preview/parse.ts";

export type Safe = string | { tag: string; children: Safe[] };

const MAX_MARKDOWN = 20_000;

function safe(node: RootContent | ElementContent): Safe[] {
  if (node.type === "text") return [node.value];
  if (node.type !== "element") return [];
  if (node.tagName === "img") return [String(node.properties.alt ?? "")];
  const children = node.children.flatMap(safe);
  // A link is its text; a checkbox is nothing.
  if (node.tagName === "a") return children;
  if (node.tagName === "input") return [];
  return [{ tag: node.tagName, children }];
}

export function inert(markdown: string): Safe[] {
  const source = markdown.slice(0, MAX_MARKDOWN);
  const parsed = parseMarkdown(source, "lang-");
  return parsed.kind === "tree" ? parsed.tree.children.flatMap(safe) : [source];
}

export function markdownDom(document: Document, markdown: string): HTMLElement {
  const build = (node: Safe): Node => {
    if (typeof node === "string") return document.createTextNode(node);
    const element = document.createElement(node.tag);
    element.append(...node.children.map(build));
    return element;
  };
  const box = document.createElement("div");
  box.className = "lang-doc";
  box.append(...inert(markdown).map(build));
  return box;
}

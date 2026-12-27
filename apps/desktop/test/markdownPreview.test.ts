// The Markdown preview's rules without a window (src/editor/preview/, plan 66 stage E5): the path
// resolver for images and links, the image plan, cap and kinds, the parse's bounds (in a real worker
// thread with the host's time limit), raw HTML as text, prefixed ids and footnotes, and the
// sanitiser's allowlist. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";
import { Worker } from "node:worker_threads";

import type { Element, Root } from "hast";
import type { FileContent } from "@imperium/protocol";

import { createParseHost, type WorkerLike } from "../src/editor/preview/host.ts";
import { ImageBudget, imageFromRead, MAX_IMAGE_BYTES, MAX_IMAGES, planImage } from "../src/editor/preview/images.ts";
import { MAX_DEPTH, measure, parseMarkdown, prefixDepth, type ParseResult } from "../src/editor/preview/parse.ts";
import { crossRootTarget, isMarkdownName, previewLink, resolveInRoot, splitRoot, windowsRoot } from "../src/editor/preview/paths.ts";
import { ALLOWED, blockLines, HIGHLIGHT_TOTAL_CHARS, sanitizeTree, slug } from "../src/editor/preview/sanitize.ts";

const PREFIX = "md-1-";

/** A Markdown file in the first root. */
const at = (path: string) => ({ root: 0, path });
/** A session whose folder is a UNC share, with a second folder on another share of the host. */
const UNC_ROOTS = [
  { index: 0, path: "\\\\srv\\share\\proj" },
  { index: 1, path: "\\\\srv\\other\\proj" },
];

/** A worker thread running the preview's parse, shaped as the host expects. */
function nodeWorker(): WorkerLike {
  const thread = new Worker(new URL("./support/parseWorker.ts", import.meta.url));
  const shaped: WorkerLike = {
    postMessage: (message) => thread.postMessage(message),
    terminate: () => void thread.terminate(),
    onmessage: null,
    onerror: null,
  };
  thread.on("message", (data) => shaped.onmessage?.({ data }));
  thread.on("error", (error) => shaped.onerror?.(error));
  return shaped;
}

const tree = (source: string): Root => {
  const result = parseMarkdown(source, PREFIX);
  assert.equal(result.kind, "tree");
  return (result as Extract<ParseResult, { kind: "tree" }>).tree;
};

/** Every element of a tree, depth first. */
function elements(node: { children?: unknown[] }): Element[] {
  const found: Element[] = [];
  const stack = [...(node.children ?? [])] as (Element | { type: string })[];
  while (stack.length > 0) {
    const next = stack.pop()!;
    if (next.type === "element") {
      found.push(next as Element);
      stack.push(...((next as Element).children as Element[]));
    }
  }
  return found;
}

const textOf = (node: { type: string; value?: string; children?: unknown[] }): string =>
  node.type === "text" ? (node.value ?? "") : (node.children ?? []).map((child) => textOf(child as never)).join("");

// ---- paths ----------------------------------------------------------------------------------------

test("image and link paths resolve inside the file's root and nowhere else", () => {
  assert.deepEqual(resolveInRoot("docs/guide.md", "./a.png"), { ok: true, path: "docs/a.png" });
  assert.deepEqual(resolveInRoot("docs/guide.md", "a.png"), { ok: true, path: "docs/a.png" });
  assert.deepEqual(resolveInRoot("docs/guide.md", "../img/a.png"), { ok: true, path: "img/a.png" });
  assert.deepEqual(resolveInRoot("docs/guide.md", "my%20picture.png"), { ok: true, path: "docs/my picture.png" });
  assert.deepEqual(resolveInRoot("README.md", "docs/./x/../a.png"), { ok: true, path: "docs/a.png" });

  // Climbing out of the root is refused before any call.
  const out = resolveInRoot("docs/guide.md", "../../x.png");
  assert.equal(out.ok, false);
  // Absolute paths, in every spelling.
  for (const absolute of ["/etc/passwd", "\\\\server\\share\\a.png", "C:/Windows/a.png", "c:\\a.png", "file:///etc/passwd"]) {
    assert.equal(resolveInRoot("docs/guide.md", absolute).ok, false, absolute);
  }
  // Escaped dots and separators, in either case.
  for (const escaped of ["%2e%2e/%2e%2e/x.png", "%2E%2E/x.png", "..%2fx.png", "..%5Cx.png", "a%00.png"]) {
    assert.equal(resolveInRoot("docs/guide.md", escaped).ok, false, escaped);
  }
  assert.equal(resolveInRoot("docs/guide.md", "..\\x.png").ok, false);
  assert.equal(resolveInRoot("docs/guide.md", "%E0%A4%A").ok, false);
  assert.equal(resolveInRoot("docs/guide.md", "..").ok, false);
});

test("a link outside the file's root is text and never reaches Imperium Core", () => {
  // In a root that is itself a UNC share, climbing out would name another host: refused here,
  // with the session's folders known and with none.
  for (const roots of [UNC_ROOTS, []]) {
    assert.equal(previewLink(at("a.md"), "../../../evil/s/x.md", roots).kind, "blocked");
    assert.equal(previewLink(at("docs/a.md"), "../../../../attacker.example/share/x.md", roots).kind, "blocked");
    assert.equal(previewLink(at("a.md"), "../attacker@SSL@443/DavWWWRoot/x.md", roots).kind, "blocked");
    assert.equal(previewLink(at("a.md"), "../../other/share/x.md", roots).kind, "blocked");
  }
  assert.equal(crossRootTarget(UNC_ROOTS, 0, "a.md", "../../../../evil/share/x.md"), null);
  // UNC, file and network-path spellings.
  for (const href of ["\\\\evil\\share\\x.md","//evil/share/x.md", "file://evil/share/x.md", "file:///C:/Windows/win.ini"]) {
    assert.equal(previewLink(at("docs/a.md"), href).kind, "blocked", href);
  }
  // A drive in the middle of a path.
  const drive = previewLink(at("docs/a.md"), "x/../C:/Windows/win.ini");
  assert.equal(drive.kind, "blocked");
  assert.match(drive.kind === "blocked" ? drive.reason : "", /drive/);
  assert.equal(resolveInRoot("docs/a.md", "notes.md:stream").ok, false);
  // Names of dots and spaces, or ending in one, which Windows could read as `..` or another name.
  for (const odd of [".. /x.md", "... /x.md", ". /x.md", "...", "docs./x.md", "x.md.", "x.md ", "a%20/x.md"]) {
    assert.equal(resolveInRoot("docs/a.md", odd).ok, false, odd);
    // (A link's address is trimmed at its ends first, as the URL parser does.)
    if (!odd.endsWith(" ")) assert.equal(previewLink(at("docs/a.md"), odd, UNC_ROOTS).kind, "blocked", odd);
  }
  assert.equal(resolveInRoot("docs/a.md", "../x.md").ok, true);
  // Under a POSIX root `a.` and `a ` are plain names; dots and spaces alone stay refused.
  const posix = [{ index: 0, path: "/work/demo" }];
  assert.deepEqual(resolveInRoot("docs/a.md", "x.md.", false), { ok: true, path: "docs/x.md." });
  assert.deepEqual(resolveInRoot("docs/a.md", "dir./x.md", false), { ok: true, path: "docs/dir./x.md" });
  assert.deepEqual(previewLink(at("docs/a.md"), "x.md.", posix), { kind: "file", path: "docs/x.md." });
  assert.equal(planImage("docs/a.md", "shot.png.", false).kind, "local");
  for (const odd of [".. /x.md", "... /x.md", ". /x.md", "..."]) {
    assert.equal(resolveInRoot("docs/a.md", odd, false).ok, false, odd);
    assert.equal(previewLink(at("docs/a.md"), odd, posix).kind, "blocked", odd);
  }
  // A drive or share root, or one not known yet, is held to Windows' rule.
  assert.equal(windowsRoot(posix, 0), false);
  assert.equal(windowsRoot(UNC_ROOTS, 0), true);
  assert.equal(windowsRoot([{ index: 0, path: "C:\\work" }], 0), true);
  assert.equal(windowsRoot([], 0), true);
  assert.equal(previewLink(at("docs/a.md"), "x.md.", []).kind, "blocked");
  // Inside the root it opens the file; anchors and web addresses keep their kinds.
  assert.deepEqual(previewLink(at("docs/a.md"), "../README.md#top"), { kind: "file", path: "README.md" });
  assert.deepEqual(previewLink(at("docs/a.md"), "#setup"), { kind: "anchor", fragment: "setup" });
  assert.equal(previewLink(at("docs/a.md"), "https://example.com/").kind, "external");
});

test("a link into another folder of the session asks files.locate; one into no folder stays text", () => {
  const roots = [
    { index: 0, path: "/work/demo" },
    { index: 1, path: "/work/shared" },
  ];
  assert.deepEqual(previewLink({ root: 0, path: "docs/a.md" }, "../../shared/notes.md", roots), { kind: "locate", absolute: "/work/shared/notes.md" });
  assert.equal(previewLink({ root: 0, path: "docs/a.md" }, "../../shared/notes.md").kind, "blocked");
  assert.equal(previewLink({ root: 0, path: "docs/a.md" }, "../../elsewhere/notes.md", roots).kind, "blocked");
  assert.equal(previewLink({ root: 0, path: "docs/a.md" }, "../../shared", roots).kind, "blocked");
  assert.equal(previewLink({ root: 0, path: "a.md" }, "../../../etc/passwd", roots).kind, "blocked");
  assert.equal(previewLink({ root: 0, path: "a.md" }, "../%2e%2e/shared/x.md", roots).kind, "blocked");
  assert.equal(previewLink({ root: 0, path: "a.md" }, "../sharedx/x.md", roots).kind, "blocked");

  // Windows drives and shares: case folded, never past the drive or share.
  const windows = [
    { index: 0, path: "C:\\Work\\Demo" },
    { index: 1, path: "c:\\work\\Shared" },
    { index: 2, path: "\\\\srv\\share\\proj" },
    { index: 3, path: "\\\\srv\\share\\lib" },
  ];
  assert.equal(crossRootTarget(windows, 0, "a.md", "../shared/b.md"), "C:\\Work\\shared\\b.md");
  assert.equal(crossRootTarget(windows, 2, "a.md", "../lib/b.md"), "\\\\srv\\share\\lib\\b.md");
  assert.equal(crossRootTarget(windows, 2, "a.md", "../../share/lib/b.md"), null);
  assert.equal(crossRootTarget(windows, 0, "a.md", "../../../srv/share/lib/b.md"), null);
  // A verbatim root is not followed out of.
  assert.equal(crossRootTarget([{ index: 0, path: "\\\\?\\C:\\a" }, { index: 1, path: "\\\\?\\C:\\b" }], 0, "x.md", "../b/y.md"), null);
  assert.deepEqual(splitRoot("\\\\srv\\share\\proj"), { prefix: "\\\\srv\\share", separator: "\\", folded: true, parts: ["proj"] });
});

test("only .md and .markdown files are previewed", () => {
  assert.equal(isMarkdownName("README.md"), true);
  assert.equal(isMarkdownName("notes.MARKDOWN"), true);
  assert.equal(isMarkdownName("readme.mdx"), false);
  assert.equal(isMarkdownName("md"), false);
});

// ---- images ---------------------------------------------------------------------------------------

test("an image is local inside the root, never remote, never SVG", () => {
  assert.deepEqual(planImage("docs/a.md", "./pixel.png"), { kind: "local", path: "docs/pixel.png" });
  assert.deepEqual(planImage("docs/a.md", "https://tracker.example/p.png?u=1"), { kind: "remote", host: "tracker.example", href: "https://tracker.example/p.png?u=1" });
  assert.equal(planImage("docs/a.md", "logo.svg").kind, "refused");
  assert.equal(planImage("docs/a.md", "logo.SVGZ").kind, "refused");
  assert.equal(planImage("docs/a.md", "../../x.png").kind, "refused");
  assert.equal(planImage("docs/a.md", "/etc/x.png").kind, "refused");
  assert.equal(planImage("docs/a.md", "data:image/png;base64,AAAA").kind, "refused");
  assert.equal(planImage("docs/a.md", "javascript:alert(1)").kind, "refused");
  assert.equal(planImage("docs/a.md", "file:///etc/x.png").kind, "refused");
  assert.equal(planImage("docs/a.md", "mailto:a@example.com").kind, "refused");
  for (const unc of ["\\\\host\\share\\a.png", "file://host/share/a.png", "//host/share/a.png", "x/../C:/a.png"]) {
    assert.equal(planImage("docs/a.md", unc).kind, "refused", unc);
  }
});

test("an image shows only when Imperium Core found an image, within the caps", () => {
  const base = { size: 70, modified_ms: 0, etag: "e", offset: 0 };
  const png: FileContent = { ...base, kind: "image", image: { mime: "image/png", data: "AAAA" } };
  const budget = new ImageBudget();
  assert.deepEqual(imageFromRead(png, budget), { kind: "shown", src: "data:image/png;base64,AAAA" });
  // A text file named .png reads as text: a placeholder.
  assert.equal(imageFromRead({ ...base, kind: "text", text: "hello" }, budget).kind, "placeholder");
  assert.equal(imageFromRead({ ...base, kind: "binary", note: "The file holds a NUL byte, so it is not text." }, budget).kind, "placeholder");
  // SVG, if Imperium Core ever reported it as an image, is not shown.
  assert.equal(imageFromRead({ ...base, kind: "image", image: { mime: "image/svg+xml", data: "AAAA" } }, budget).kind, "placeholder");

  // At most MAX_IMAGES images and MAX_IMAGE_BYTES in all.
  const counted = new ImageBudget();
  let taken = 0;
  for (let index = 0; index < 60; index++) if (counted.take()) taken++;
  assert.equal(taken, MAX_IMAGES);
  const bytes = new ImageBudget();
  assert.equal(imageFromRead({ ...png, size: MAX_IMAGE_BYTES - 10 }, bytes).kind, "shown");
  assert.equal(imageFromRead({ ...png, size: 11 }, bytes).kind, "placeholder");
  assert.equal(imageFromRead({ ...png, size: 10 }, bytes).kind, "shown");
});

// ---- parse bounds ---------------------------------------------------------------------------------

test("the prefix scan counts nested quotes and list markers", () => {
  assert.equal(prefixDepth("plain text\n"), 0);
  assert.equal(prefixDepth("> > quote\n- a\n  - b\n"), 2);
  assert.equal(prefixDepth("1. - > x\n"), 3);
  assert.equal(prefixDepth("- ".repeat(10_000) + "x\n"), 10_000);
  assert.equal(prefixDepth(">".repeat(500)), 500);
});

test("a hostile nesting or size ends in too complex within 3 s, through the worker and its time bound", async () => {
  const host = createParseHost(nodeWorker);
  try {
    const cases = {
      "a 10,000-deep nested list": "- ".repeat(10_000) + "x\n",
      "10,000 nested quotes": ">".repeat(10_000) + " x\n",
      "a 300,000-node file": "a\n\n".repeat(150_000),
      "10,000 nested emphasis runs": "*a ".repeat(10_000) + "x" + " b*".repeat(10_000),
    };
    for (const [name, source] of Object.entries(cases)) {
      const started = performance.now();
      const result = await host.parse(source, PREFIX);
      const took = performance.now() - started;
      assert.equal(result?.kind, "too-complex", name);
      assert.ok(took < 3000, `${name} took ${Math.round(took)} ms`);
    }
    // The host still parses after a worker was ended.
    const ok = await host.parse("# Fine\n", PREFIX);
    assert.equal(ok?.kind, "tree");
  } finally {
    host.dispose();
  }
});

test("a newer parse replaces one in flight", async () => {
  const host = createParseHost(nodeWorker);
  try {
    const first = host.parse("a\n\n".repeat(50_000), PREFIX);
    const second = host.parse("# Latest\n", PREFIX);
    assert.equal(await first, null);
    assert.equal((await second)?.kind, "tree");
  } finally {
    host.dispose();
  }
});

test("the tree measure stops at the bounds", () => {
  let deep: { children: unknown[] } = { children: [] };
  const root = deep;
  for (let level = 0; level < MAX_DEPTH + 50; level++) {
    const child = { children: [] };
    deep.children.push(child);
    deep = child;
  }
  assert.ok(measure(root).depth > MAX_DEPTH);
});

// ---- the pipeline ---------------------------------------------------------------------------------

const HOSTILE = [
  '<script>window.__pwned = 1</script>',
  "",
  'Inline <img src=x onerror="window.__pwned = 2"> and <a href="javascript:alert(1)">raw</a>.',
  "",
  "<iframe src=\"http://sentinel.invalid/frame\"></iframe>",
  "",
  "<style>body { display: none }</style>",
  "",
  "[click](javascript:alert(1)) and ![remote](http://sentinel.invalid/pixel.png)",
].join("\n");

test("raw HTML stays text and never becomes an element", () => {
  const safe = sanitizeTree(tree(HOSTILE), PREFIX);
  const tags = new Set(elements(safe).map((element) => element.tagName));
  for (const tag of ["script", "iframe", "style"]) assert.equal(tags.has(tag), false, tag);
  const text = textOf(safe as never);
  assert.match(text, /<script>window.__pwned = 1<\/script>/);
  assert.match(text, /<img src=x onerror=/);
  assert.match(text, /<iframe src=/);
  for (const element of elements(safe)) {
    assert.ok(ALLOWED.has(element.tagName), element.tagName);
    for (const key of Object.keys(element.properties)) {
      assert.ok(!/^on/i.test(key), `${element.tagName} keeps ${key}`);
      assert.notEqual(key, "style");
    }
  }
});

test("ids are prefixed: headings get slugs and footnotes the tab's prefix", () => {
  const safe = sanitizeTree(tree("# Hello, World!\n\n## Hello, World!\n\nText[^n].\n\n[^n]: The note.\n"), PREFIX);
  const ids = elements(safe).flatMap((element) => (typeof element.properties.id === "string" ? [element.properties.id] : []));
  assert.ok(ids.length >= 4, ids.join(" "));
  for (const id of ids) assert.ok(id.startsWith(PREFIX), id);
  assert.ok(ids.includes(`${PREFIX}hello-world`));
  assert.ok(ids.includes(`${PREFIX}hello-world-1`));
  const reference = elements(safe).find((element) => element.tagName === "a" && element.properties.dataFootnoteRef);
  assert.ok(reference);
  assert.equal(reference.properties.href, `#${PREFIX}fn-n`);
  assert.ok(elements(safe).some((element) => element.properties.id === `${PREFIX}fn-n`));
  assert.ok(elements(safe).some((element) => element.tagName === "section"));
  assert.equal(slug("Ünïcode — dash"), "ünïcode--dash");
});

test("elements outside the allowlist become their text; GFM keeps its parts", () => {
  const source = "| a | b |\n| :-: | --: |\n| 1 | 2 |\n\n- [x] done\n- [ ] open\n\n~~old~~\n\n```js\nlet x = 1;\n```\n";
  const safe = sanitizeTree(tree(source), PREFIX);
  const tags = new Set(elements(safe).map((element) => element.tagName));
  for (const tag of ["table", "thead", "tbody", "tr", "th", "td", "ul", "li", "input", "del", "pre", "code"]) assert.ok(tags.has(tag), tag);
  const boxes = elements(safe).filter((element) => element.tagName === "input");
  assert.ok(boxes.every((box) => box.properties.disabled === true && box.properties.type === "checkbox"));
  const aligned = elements(safe).filter((element) => element.tagName === "th").map((cell) => String(cell.properties.className));
  assert.deepEqual(aligned.sort(), ["md-align-center", "md-align-right"]);
  const code = elements(safe).find((element) => element.tagName === "code");
  assert.deepEqual(code?.properties.className, ["language-js"]);

  // A crafted tree from anywhere else is held to the same list.
  const crafted: Root = {
    type: "root",
    children: [
      { type: "element", tagName: "div", properties: { onClick: "x", style: "color: red" }, children: [{ type: "text", value: "kept text" }] },
      { type: "element", tagName: "p", properties: { id: "app-root", style: "x", onMouseOver: "y" }, children: [] },
    ],
  };
  const cleaned = sanitizeTree(crafted, PREFIX);
  assert.equal(cleaned.children[0].type, "text");
  const paragraph = cleaned.children[1] as Element;
  assert.deepEqual(Object.keys(paragraph.properties), []);
});

test("highlighting stops after HIGHLIGHT_TOTAL_CHARS of code, in document order", () => {
  const fence = "```";
  const block = "x".repeat(90_000);
  const source = `${fence}js\n${block}\n${fence}\n\n- ${fence}js\n  ${block}\n  ${fence}\n\n${fence}js\n${block}\n${fence}\n`;
  const safe = sanitizeTree(tree(source), PREFIX);
  const plain = elements(safe)
    .filter((element) => element.tagName === "pre")
    .map((element) => element.properties.dataPlain === true);
  assert.deepEqual(plain.sort(), [false, false, true]);
  assert.equal(HIGHLIGHT_TOTAL_CHARS, 200_000);
});

test("each top-level block carries its source line", () => {
  const safe = sanitizeTree(tree("# One\n\nTwo\n\n- three\n\n```\nfour\n```\n"), PREFIX);
  assert.deepEqual(blockLines(safe), [1, 3, 5, 7]);
});

test("the time bound starts when the worker is running, not while it loads", async () => {
  let started = (): void => {};
  let sent = { id: 0 };
  const worker: WorkerLike = {
    ready: new Promise((resolve) => (started = resolve)),
    postMessage: (message) => (sent = message as { id: number }),
    terminate: () => {},
    onmessage: null,
  };
  const host = createParseHost(() => worker, 20);
  const answer = host.parse("# a", "p-");
  // Longer than the bound: nothing is refused while the worker's code loads.
  await new Promise((resolve) => setTimeout(resolve, 60));
  const result: ParseResult = { kind: "tree", tree: { type: "root", children: [] } };
  worker.onmessage!({ data: { id: sent.id, result } });
  assert.deepEqual(await answer, result);
  // Once it runs, a parse that does not answer is ended.
  const stuck = host.parse("# b", "p-");
  started();
  assert.equal((await stuck)?.kind, "too-complex");
  host.dispose();
});

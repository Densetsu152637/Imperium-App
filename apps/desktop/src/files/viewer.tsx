// The text view of the Files panel: CodeMirror 6 with line numbers, search and replace, go to
// line, editing with undo when the file is writable, and a language loaded on demand from `@codemirror/language-data` (D13). The
// text is only ever handed to the editor as a document, which draws it as text nodes, so a file
// that holds markup or script shows as source and runs nothing. Bidirectional controls,
// zero-width and control characters are drawn as visible markers (content.ts decides which).
// Colours come from the tokens in styles/panels.css; the editor's own theme is not used.

import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { Compartment, EditorState, StateEffect, StateField, type Extension } from "@codemirror/state";
import { Decoration, EditorView, highlightSpecialChars, keymap, lineNumbers, type DecorationSet } from "@codemirror/view";
import { LanguageDescription, syntaxHighlighting } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { closeSearchPanel, gotoLine, openSearchPanel, search, searchKeymap } from "@codemirror/search";
import { classHighlighter } from "@lezer/highlight";
import { useEffect, useRef } from "react";

import { PROPERTIES, type Colours } from "../editor/themes/importer.ts";
import { clampPosition, MARKED_CHARS, markerLabel } from "./content.ts";
import { serverView, type ServerFile } from "../editor/lang/extension.ts";
import { lintView } from "../editor/lang/lint.ts";
import { semanticStyleOf, semanticTokens, setTokens, type SemanticStyle } from "../editor/lang/semantic.ts";
import type { Check } from "../editor/lang/builtinChecks.ts";

/** What the panel's menu asks of the editor. */
export type ViewerApi = { find(): void; goToLine(): void; focus(): void };

/** A line (and column) to bring into view and mark; `key` changes for each request, so asking for the same line again scrolls again. */
export type ViewerTarget = { line?: number; column?: number; key: number };

const setTargetLine = StateEffect.define<number | null>();
const targetLine = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(value, transaction) {
    let next = value.map(transaction.changes);
    for (const effect of transaction.effects) {
      if (effect.is(setTargetLine)) next = effect.value === null ? Decoration.none : Decoration.set([Decoration.line({ class: "files-target-line" }).range(effect.value)]);
    }
    return next;
  },
  provide: (field) => EditorView.decorations.from(field),
});

/** One marker: the character's code point, with its name in `data-name`. */
function marker(code: number): HTMLElement {
  const { code: label, name } = markerLabel(code);
  const span = document.createElement("span");
  span.className = "files-marker";
  // The editor's content is a textbox, whose children assistive technology reads as plain text:
  // the code point is the text, and the name shows as the marker's tooltip.
  span.dataset.name = name;
  span.textContent = label;
  return span;
}

// Shared by every editor, so a state kept while its file was off screen can be reconfigured.
const language = new Compartment();
const mode = new Compartment();
const layout = new Compartment();
const layoutExtensions = (wrap: boolean, tabSize: number): Extension[] => [EditorState.tabSize.of(tabSize), wrap ? EditorView.lineWrapping : []];

/**
 * Escape in the text with Find open closes it. CodeMirror's Esc-then-Tab rule only sees an Escape
 * no key binding took, so arm it here too (for its own two seconds); false with no Find open.
 */
function closeSearchThenTabLeaves(view: EditorView): boolean {
  if (!closeSearchPanel(view)) return false;
  view.setTabFocusMode(2000);
  return true;
}

/** What depends on whether the file may be edited. */
function modeExtensions(editable: boolean, label: string, leave: () => boolean): Extension[] {
  const attributes = EditorView.contentAttributes.of({ tabindex: "0", "aria-readonly": String(!editable), "aria-label": label });
  if (!editable) {
    // A read-only view is not focusable by default; the keyboard reaches it, scrolls it and searches it from here.
    return [EditorState.readOnly.of(true), EditorView.editable.of(false), attributes, keymap.of(searchKeymap), keymap.of([{ key: "Escape", run: leave }])];
  }
  // Tab indents; Esc then Tab leaves the editor (CodeMirror's own rule), and F6 leaves it at once.
  return [attributes, keymap.of([{ key: "F6", run: leave }, { key: "Escape", run: closeSearchThenTabLeaves }, ...searchKeymap, ...historyKeymap, ...defaultKeymap, indentWithTab])];
}

const lint = new Compartment();
const semanticLook = new Compartment();

/** The extensions of one editor. */
function extensions(editable: boolean, label: string, leave: () => boolean, changed: (text: string) => void): Extension[] {
  return [
    lint.of([]),
    history(),
    mode.of(modeExtensions(editable, label, leave)),
    layout.of(layoutExtensions(false, 4)),
    lineNumbers(),
    highlightSpecialChars({ specialChars: new RegExp(MARKED_CHARS.source, "gu"), render: (code) => marker(code) }),
    syntaxHighlighting(classHighlighter),
    semanticTokens(),
    semanticLook.of([]),
    search({ top: true }),
    targetLine,
    language.of([]),
    EditorView.updateListener.of((update) => {
      if (update.docChanged) changed(update.state.doc.toString());
    }),
  ];
}

export function Viewer({
  text,
  name,
  highlight,
  label,
  target,
  onReady,
  onEscape,
  editable = false,
  initial,
  onChange,
  onState,
  wrap = false,
  tabSize = 4,
  colours,
  check,
  path,
  server,
  semantic = null,
  saved,
}: {
  text: string;
  /** The file's name, which picks the language. */
  name: string;
  /** Off for a very large file or a very long line (content.ts). */
  highlight: boolean;
  /** The editor's accessible name. */
  label: string;
  target: ViewerTarget | null;
  /** Called with the editor's actions when it exists, and with null when it goes. */
  onReady?: (api: ViewerApi | null) => void;
  /** Escape in the text (no search open): true when it moved the keyboard elsewhere. */
  onEscape?: () => boolean;
  editable?: boolean;
  /** The state kept from the last time this file was on screen, with its undo history. */
  initial?: EditorState;
  onChange?: (text: string) => void;
  /** Called with the state when the editor goes. */
  onState?: (state: EditorState) => void;
  wrap?: boolean;
  tabSize?: number;
  /** The chosen editor theme's colours; none follows the app. */
  colours?: Colours;
  /** Checks the text for the built-in problems. */
  check?: Check;
  /** The path the check is told, so that `.vscode/` files allow comments; the name by default. */
  path?: string;
  /** The file's language server, when the settings allow one. */
  server?: ServerFile;
  /** How the server's semantic tokens are coloured; null draws none. */
  semantic?: SemanticStyle;
  /** Counts the user's own saves; a refresh of the file never counts. */
  saved?: number;
}) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const first = useRef({ text, label, editable, initial });
  const changed = useRef(onChange);
  changed.current = onChange;
  const kept = useRef(onState);
  kept.current = onState;
  const ready = useRef(onReady);
  ready.current = onReady;
  const escape = useRef(onEscape);
  escape.current = onEscape;

  // The editor lives as long as the file does: the panel keys this component by path.
  useEffect(() => {
    if (!host.current) return;
    const start = first.current;
    const config = extensions(start.editable, start.label, () => escape.current?.() ?? false, (next) => changed.current?.(next));
    const state = start.initial
      ? start.initial.update({ effects: StateEffect.reconfigure.of(config) }).state
      : EditorState.create({ doc: start.text, extensions: config });
    const created = new EditorView({ parent: host.current, state });
    view.current = created;
    ready.current?.({ find: () => void openSearchPanel(created), goToLine: () => void gotoLine(created), focus: () => created.focus() });
    return () => {
      ready.current?.(null);
      kept.current?.(created.state);
      created.destroy();
      view.current = null;
    };
  }, []);

  useEffect(() => {
    view.current?.dispatch({ effects: layout.reconfigure(layoutExtensions(wrap, tabSize)) });
  }, [wrap, tabSize]);

  useEffect(() => {
    const element = host.current;
    if (!element) return;
    for (const property of PROPERTIES) {
      const colour = colours?.[property];
      if (colour) element.style.setProperty(property, colour);
      else element.style.removeProperty(property);
    }
  }, [colours]);

  useEffect(() => {
    view.current?.dispatch({ effects: semanticLook.reconfigure(semanticStyleOf.of(semantic)) });
  }, [semantic]);

  // Problems are shown for a file worth highlighting.
  const served = useRef<ReturnType<typeof serverView> | null>(null);
  useEffect(() => {
    const link = highlight && server ? serverView(server) : null;
    served.current = link;
    view.current?.dispatch({
      effects: lint.reconfigure(highlight ? [lintView(path ?? name, check, link?.current), link?.extension ?? []] : []),
    });
    return () => {
      // The plugin's end closes the buffer with its server.
      view.current?.dispatch({ effects: [lint.reconfigure([]), setTokens.of([])] });
    };
  }, [name, path, highlight, check, server]);

  const lastSaved = useRef(saved);
  useEffect(() => {
    if (saved === lastSaved.current) return;
    lastSaved.current = saved;
    if (view.current) served.current?.saved(view.current);
  }, [saved]);

  // A refreshed file replaces the document; the scroll position stays where it was.
  useEffect(() => {
    const current = view.current;
    if (!current || current.state.doc.toString() === text) return;
    // Only the part that differs is replaced, so a cursor outside it stays on its text.
    const old = current.state.doc.toString();
    let from = 0;
    while (from < old.length && from < text.length && old[from] === text[from]) from += 1;
    let end = 0;
    while (end < old.length - from && end < text.length - from && old[old.length - 1 - end] === text[text.length - 1 - end]) end += 1;
    current.dispatch({ changes: { from, to: old.length - end, insert: text.slice(from, text.length - end) } });
  }, [text]);

  useEffect(() => {
    view.current?.dispatch({ effects: mode.reconfigure(modeExtensions(editable, label, () => escape.current?.() ?? false)) });
  }, [editable, label]);

  // The language is loaded when the file has one, and only for a file worth highlighting.
  useEffect(() => {
    const current = view.current;
    if (!current) return;
    let live = true;
    const description = highlight ? LanguageDescription.matchFilename(languages, name) : null;
    if (!description) {
      current.dispatch({ effects: language.reconfigure([]) });
      return;
    }
    description
      .load()
      .then((support) => {
        if (live && view.current === current) current.dispatch({ effects: language.reconfigure(support) });
      })
      // A language that fails to load leaves the text plain.
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [name, highlight]);

  // Bring the requested line into view and mark it.
  const targetKey = target?.key;
  useEffect(() => {
    const current = view.current;
    if (!current || target === null) return;
    const doc = current.state.doc;
    const position = clampPosition(target.line, target.column, doc.lines, (line) => doc.line(line).length);
    const line = doc.line(position.line);
    const at = line.from + position.column - 1;
    current.dispatch({
      selection: { anchor: at },
      effects: [EditorView.scrollIntoView(at, { y: "center" }), setTargetLine.of(target.line === undefined ? null : line.from)],
    });
    // Only a new request moves the view.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [targetKey]);

  return <div ref={host} className="files-viewer" />;
}

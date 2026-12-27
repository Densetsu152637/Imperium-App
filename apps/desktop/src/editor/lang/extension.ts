// The editor's side of a language server (66/E11): opens the buffer, sends it when typing pauses,
// shows the server's problems, completion and hover. Calls go through the app's `lang_request`.

import { autocompletion, pickedCompletion, snippet, type Completion, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { setDiagnostics, type Diagnostic } from "@codemirror/lint";
import { ChangeSet, EditorState, type Extension, type Text } from "@codemirror/state";
import { EditorView, hoverTooltip, ViewPlugin, type ViewUpdate } from "@codemirror/view";
import type { LangResponse } from "@imperium/protocol";

import { markdownDom } from "./markdown.ts";
import { readTokens, setTokens, tokenRanges } from "./semantic.ts";
import { publishedFor, subscribeProblems, type Published } from "./problemStore.ts";
import { completionItems, debounceMs, editIn, mapDiagnostics, markdownOf, snippetTemplate, type Item, type LangSettings } from "./server.ts";

export type Request = (method: string, params: unknown) => Promise<unknown>;

export type ServerFile = { sessionId: string; path: string; request: Request; settings: LangSettings };

let versions = 0;

export function serverView(file: ServerFile): { extension: Extension; current: () => Diagnostic[] | null; saved: (view: EditorView) => void } {
  const target = { session_id: file.sessionId, path: file.path };
  let queue: Promise<unknown> = Promise.resolve();
  // Calls keep their order; a refusal (no trust, no server) leaves the built-in checks.
  const call = (method: string, params: unknown): Promise<unknown> => {
    const next = queue.then(() => file.request(method, params));
    queue = next.catch(() => undefined);
    return next;
  };

  let sentDoc: Text | null = null;
  let since: ChangeSet | null = null;
  let version = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let list: Diagnostic[] | null = null;
  let seen: Published | undefined;

  let alive = true;
  // Semantic tokens for the text the server last saw; a server without them draws none.
  const colour = async (view: EditorView) => {
    const doc = sentDoc;
    if (file.settings.semantic === "off" || !doc) return;
    try {
      const tokens = readTokens(await call("lang.semantic_tokens", target));
      if (alive && doc === sentDoc && since) view.dispatch({ effects: setTokens.of(tokenRanges(doc, since, tokens)) });
    } catch {
      // An older daemon or a refusal: the grammar's colours stay.
    }
  };

  const send = (method: "lang.open" | "lang.change", doc: Text, view: EditorView) => {
    version = ++versions;
    sentDoc = doc;
    since = ChangeSet.empty(doc.length);
    const sent = call(method, { file: target, text: doc.toString(), version }).catch(() => undefined);
    void colour(view);
    return sent;
  };
  const flush = (view: EditorView) => {
    clearTimeout(timer);
    if (sentDoc && !view.state.doc.eq(sentDoc)) void send("lang.change", view.state.doc, view);
  };

  const show = (view: EditorView) => {
    const published = publishedFor(file.path);
    if (!published || published === seen || !sentDoc || !since) return;
    // A list for an older text: a newer one is on its way.
    if (published.version != null && published.version < version) return;
    seen = published;
    list = mapDiagnostics(sentDoc, since, published.diagnostics, published.stale);
    view.dispatch(setDiagnostics(view.state, list));
    // A server that has just read the project has tokens now too.
    void colour(view);
  };

  const plugin = ViewPlugin.define((view) => {
    void send("lang.open", view.state.doc, view);
    const stop = subscribeProblems(() => show(view));
    queueMicrotask(() => show(view));
    return {
      update(update: ViewUpdate) {
        if (!update.docChanged) return;
        since = since && since.compose(update.changes);
        list = list && list.map((one) => {
          const from = update.changes.mapPos(one.from, 1);
          return { ...one, from, to: Math.max(from, update.changes.mapPos(one.to, -1)) };
        });
        if (file.settings.lintOn === "save") return;
        clearTimeout(timer);
        timer = setTimeout(() => flush(update.view), debounceMs(update.state.doc.lines));
      },
      destroy() {
        alive = false;
        clearTimeout(timer);
        stop();
        void call("lang.close", target).catch(() => undefined);
      },
    };
  });

  const ask = async (view: EditorView, method: "lang.completion" | "lang.hover", pos: number) => {
    if (file.settings.lintOn !== "save") flush(view);
    const line = view.state.doc.lineAt(pos);
    const answer = (await call(method, { file: target, line: line.number - 1, column: pos - line.from })) as LangResponse;
    return answer.result;
  };

  const option = (item: Item, synced: boolean): Completion => ({
    label: item.label,
    detail: item.detail,
    info: item.documentation ? () => markdownDom(document, item.documentation!) : undefined,
    apply: (view, completion, from, to) => {
      const doc = view.state.doc;
      // The server's own range counts only while it matches what is typed.
      const edit = synced ? editIn(doc, item.edit) : null;
      const start = edit && edit.from <= from ? edit.from : from;
      const extra = item.additional.map((one) => editIn(doc, one)).filter((one) => one !== null && (one.to <= start || one.from >= to)) as NonNullable<ReturnType<typeof editIn>>[];
      const changes = view.state.changes(extra);
      view.dispatch({ changes });
      const at = changes.mapPos(start, 1);
      const end = changes.mapPos(to, 1);
      if (item.snippet) snippet(snippetTemplate(item.insert))(view, completion, at, end);
      else view.dispatch({ changes: { from: at, to: end, insert: item.insert }, selection: { anchor: at + item.insert.length }, annotations: pickedCompletion.of(completion) });
    },
  });

  const complete = async (context: CompletionContext): Promise<CompletionResult | null> => {
    const word = context.matchBefore(/[\p{L}\p{N}_$]*/u);
    const from = word?.from ?? context.pos;
    const afterDot = context.state.sliceDoc(Math.max(0, from - 1), from) === ".";
    if (!context.view || (!context.explicit && from === context.pos && !afterDot)) return null;
    try {
      const items = completionItems(await ask(context.view, "lang.completion", context.pos));
      const synced = !!sentDoc && context.state.doc.eq(sentDoc);
      return context.aborted || items.length === 0 ? null : { from, options: items.map((item) => option(item, synced)) };
    } catch {
      return null;
    }
  };

  const hover = hoverTooltip(async (view, pos) => {
    try {
      const result = (await ask(view, "lang.hover", pos)) as { contents?: unknown } | null;
      const text = markdownOf(result?.contents);
      return text ? { pos, create: () => ({ dom: markdownDom(document, text) }) } : null;
    } catch {
      return null;
    }
  });

  return {
    extension: [plugin, autocompletion(), EditorState.languageData.of(() => [{ autocomplete: complete }]), hover],
    current: () => list,
    saved: (view) => {
      flush(view);
      void call("lang.did_save", target).catch(() => undefined);
    },
  };
}

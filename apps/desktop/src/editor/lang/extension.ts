// The editor's side of a language server (66/E11): opens the buffer, sends it when typing pauses,
// shows the server's problems, completion and hover. Calls go through the app's `lang_request`.

import { autocompletion, pickedCompletion, snippet, type Completion, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { setDiagnostics, type Diagnostic } from "@codemirror/lint";
import { ChangeSet, EditorState, type Extension, type Text } from "@codemirror/state";
import { EditorView, hoverTooltip, keymap, ViewPlugin, type ViewUpdate } from "@codemirror/view";
import type { LangResponse } from "@imperium/protocol";

import { minimalChange, offeredActions, planEdits, runsOnSave, SAVE_TIMEOUT_MS, within, type SaveModes } from "./edits.ts";
import type { Review } from "./ReviewDialog.tsx";
import { markdownDom } from "./markdown.ts";
import { readTokens, setTokens, tokenRanges } from "./semantic.ts";
import { publishedFor, subscribeProblems, type Published } from "./problemStore.ts";
import { completionItems, debounceMs, editIn, mapDiagnostics, markdownOf, snippetTemplate, type Item, type LangSettings } from "./server.ts";

export type Request = (method: string, params: unknown) => Promise<unknown>;

/** What a save runs first; the answer is the note to show, if any. */
export type BeforeSave = (explicit: boolean) => Promise<string | null>;

export type ServerFile = {
  sessionId: string;
  path: string;
  request: Request;
  settings: LangSettings;
  onSave?: SaveModes;
  review?(review: Review): void;
  bind?(beforeSave: BeforeSave | null): void;
};

const documents = { versions: 0 };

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
    version = ++documents.versions;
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
    file.bind?.((explicit) => beforeSave(view, explicit));
    const stop = subscribeProblems(() => show(view));
    queueMicrotask(() => show(view));
    return {
      update(update: ViewUpdate) {
        if (!update.docChanged) return;
        // The offered actions were made for the text as it was.
        closeMenu();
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
        file.bind?.(null);
        closeMenu();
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

  const range = (view: EditorView, from: number, to: number) => {
    const start = view.state.doc.lineAt(from);
    const end = view.state.doc.lineAt(to);
    return { file: target, line: start.number - 1, column: from - start.from, end_line: end.number - 1, end_column: to - end.from };
  };

  // One change, so one undo step; it only marks the buffer dirty, a save is what writes.
  const apply = (view: EditorView, text: string) => {
    const change = minimalChange(view.state.doc.toString(), text.replace(/\r\n?/g, "\n"));
    if (change) view.dispatch({ changes: change, userEvent: "input.lang" });
  };

  /**
   * Asks for a whole-file or action edit; null when the text is no longer `doc`, the one the server
   * was given: the answer is a whole file, so applying it would undo what was typed since.
   */
  const edits = async (view: EditorView, method: "lang.format" | "lang.run_action", params: unknown, late: () => boolean, doc: Text = view.state.doc) => {
    if (view.state.doc !== doc) return null;
    const answer = (await call(method, params)) as LangResponse;
    return late() || view.state.doc !== doc ? null : planEdits(answer, file.path);
  };

  const beforeSave = async (view: EditorView, explicit: boolean): Promise<string | null> => {
    const modes = file.onSave;
    if (!modes) return null;
    let note: string | null = null;
    const step = async (work: (late: () => boolean) => Promise<void>, skipped: string) => {
      try {
        const done = await within(SAVE_TIMEOUT_MS, async (late) => {
          await work(late);
          return true;
        });
        if (done === null) note = `${skipped}: the language server did not answer in 2 s.`;
      } catch (failure) {
        note = `${skipped}: ${(failure as { message?: string }).message ?? String(failure)}`;
      }
    };
    if (runsOnSave(modes.fix, explicit)) {
      await step(async (late) => {
        flush(view);
        const doc = view.state.doc;
        const answer = (await call("lang.actions", range(view, 0, doc.length))) as LangResponse;
        const fix = offeredActions(answer.result).find((one) => one.preferred);
        if (!fix || late()) return;
        const plan = await edits(view, "lang.run_action", { file: target, action: fix.id }, late, doc);
        if (!plan) return;
        if (plan.buffer !== undefined) apply(view, plan.buffer);
        // Another file is never written by a save: a save the user made offers them, an auto save drops them.
        if (plan.review.length === 0) return;
        if (explicit) file.review?.({ review: plan.review, refused: plan.refused });
        else note = `${plan.review.length} changes to other files were dropped.`;
      }, "Saved without fixes");
    }
    if (runsOnSave(modes.format, explicit)) {
      await step(async (late) => {
        flush(view);
        const plan = await edits(view, "lang.format", range(view, 0, view.state.doc.length), late);
        if (plan?.buffer !== undefined) apply(view, plan.buffer);
      }, "Saved without formatting");
    }
    return note;
  };

  let menu: HTMLElement | null = null;
  const closeMenu = () => {
    menu?.remove();
    menu = null;
  };

  const quickFix = async (view: EditorView) => {
    closeMenu();
    const box = document.createElement("div");
    box.className = "files-quickfix";
    box.setAttribute("role", "menu");
    box.setAttribute("aria-label", "Quick fix");
    box.addEventListener("keydown", (event) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      closeMenu();
      view.focus();
    });
    const say = (text: string) => {
      const line = document.createElement("p");
      line.textContent = text;
      box.append(line);
    };
    menu = box;
    view.dom.append(box);
    const { from, to } = view.state.selection.main;
    try {
      flush(view);
      const doc = view.state.doc;
      const answer = (await call("lang.actions", range(view, from, to))) as LangResponse;
      if (menu !== box) return;
      const offered = offeredActions(answer.result);
      if (offered.length === 0) say("No quick fixes here.");
      for (const action of offered) {
        const button = document.createElement("button");
        button.setAttribute("role", "menuitem");
        button.textContent = action.title;
        button.addEventListener("click", () => {
          closeMenu();
          view.focus();
          void edits(view, "lang.run_action", { file: target, action: action.id }, () => false, doc)
            .then((plan) => {
              if (!plan) return;
              if (plan.buffer !== undefined) apply(view, plan.buffer);
              if (plan.review.length > 0 || plan.refused.length > 0) file.review?.({ review: plan.review, refused: plan.refused });
            })
            .catch(() => undefined);
        });
        box.append(button);
      }
      box.querySelector("button")?.focus();
    } catch (failure) {
      if (menu === box) say(`Quick fix is not available: ${(failure as { message?: string }).message ?? String(failure)}`);
    }
  };

  const fixKeys = keymap.of([{ key: "Mod-.", run: (view) => (void quickFix(view), true) }]);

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
    extension: [plugin, autocompletion(), EditorState.languageData.of(() => [{ autocomplete: complete }]), hover, fixKeys],
    current: () => list,
    saved: (view) => {
      flush(view);
      void call("lang.did_save", target).catch(() => undefined);
    },
  };
}

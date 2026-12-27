// A quick fix or a fix on save answers with a whole file made from the text the server was given:
// it must never replace text typed since (src/editor/lang/extension.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import { EditorState, type TransactionSpec } from "@codemirror/state";
import { keymap, ViewPlugin } from "@codemirror/view";

import { serverView, type BeforeSave } from "../src/editor/lang/extension.ts";

class Node {
  children: Node[] = [];
  textContent = "";
  className = "";
  role = "";
  private listeners = new Map<string, () => void>();
  setAttribute(name: string, value: string) {
    if (name === "role") this.role = value;
  }
  addEventListener(type: string, listener: () => void) {
    this.listeners.set(type, listener);
  }
  append(...nodes: Node[]) {
    this.children.push(...nodes);
  }
  remove() {}
  focus() {}
  querySelector() {
    return this.children.find((one) => one.role === "menuitem") ?? null;
  }
  click() {
    this.listeners.get("click")?.();
  }
}

const settle = () => new Promise((done) => setTimeout(done, 5));

function editor(lintOn: "save" | "type", whileActions: () => void = () => {}) {
  let given = "";
  let save: BeforeSave | null = null;
  const served = serverView({
    sessionId: "s",
    path: "/p/a.rs",
    settings: { lintOn, semantic: "off" } as never,
    onSave: { fix: "always", format: "off" },
    bind: (beforeSave) => (save = beforeSave),
    request: async (method, params) => {
      if (method === "lang.open" || method === "lang.change") given = (params as { text: string }).text;
      if (method === "lang.actions") {
        whileActions();
        return { result: [{ id: "a", title: "Fix", preferred: true }], held_edits: [], refused: [] };
      }
      if (method === "lang.run_action") return { result: null, held_edits: [{ path: "/p/a.rs", text: `// fixed\n${given}` }], refused: [] };
      return { result: null, held_edits: [], refused: [] };
    },
  });
  let state = EditorState.create({ doc: "old\n", extensions: served.extension });
  const dom = new Node();
  let update: (changed: unknown) => void = () => {};
  const view = {
    get state() {
      return state;
    },
    dom,
    focus() {},
    dispatch(spec: TransactionSpec) {
      const transaction = state.update(spec);
      state = transaction.state;
      update({ docChanged: transaction.docChanged, changes: transaction.changes, state, view });
    },
  };
  const plugin = (served.extension as unknown[]).flat(9).find((one) => one instanceof ViewPlugin) as unknown as {
    create(view: unknown): { update(changed: unknown): void; destroy(): void };
  };
  const running = plugin.create(view);
  update = (changed) => running.update(changed);
  const type = (text: string) => view.dispatch({ changes: { from: state.doc.length, insert: text } });
  const quickFix = async () => {
    const scope = globalThis as unknown as { document?: unknown };
    scope.document = { createElement: () => new Node() };
    const binding = state.facet(keymap).flat().find((one) => one.key === "Mod-.")!;
    binding.run!(view as never);
    await settle();
    delete scope.document;
    return dom.children.at(-1)!.querySelector()!;
  };
  return { view, type, quickFix, beforeSave: () => save!(true), stop: () => running.destroy() };
}

test("a quick fix chosen on unchanged text is applied", async () => {
  const one = editor("save");
  (await one.quickFix()).click();
  await settle();
  assert.equal(one.view.state.doc.toString(), "// fixed\nold\n");
  one.stop();
});

test("a quick fix chosen after typing changes nothing", async () => {
  for (const lintOn of ["save", "type"] as const) {
    const one = editor(lintOn);
    const button = await one.quickFix();
    one.type("new\n");
    button.click();
    await settle();
    assert.equal(one.view.state.doc.toString(), "old\nnew\n");
    one.stop();
  }
});

test("typing while a save waits for the actions is kept", async () => {
  const one = editor("save", () => one.type("new\n"));
  await one.beforeSave();
  assert.equal(one.view.state.doc.toString(), "old\nnew\n");
  one.stop();
});

// Imperium's own window frame, as the page draws it (app/view/Titlebar.tsx, WindowControls.tsx) and
// as Settings offers it. What the shell builds is tested in src-tauri/src/window_frame.rs.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { register } from "node:module";
import { test } from "node:test";
import { createElement, isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
// The title bar and the settings rows import their neighbours without an extension, as Vite allows.
register(
  `data:text/javascript,${encodeURIComponent(`export async function resolve(specifier, context, next) {
    try { return await next(specifier, context); } catch (error) {
      if (!specifier.startsWith(".")) throw error;
      for (const end of [".ts", ".tsx", "/index.ts"]) { try { return await next(specifier + end, context); } catch {} }
      throw error;
    }
  }`)}`,
);
const { dragRegion, followTitlebar, frameInEffect, TitlebarRoom, WindowButtons, WindowControls } = await import("../src/app/view/WindowControls.tsx");
const { Titlebar } = await import("../src/app/view/Titlebar.tsx");
const { FieldRow } = await import("../src/settings/FieldRow.tsx");
const { FIELDS, windowFrameField } = await import("../src/settings/fields.ts");
const { DEFAULT_SETTINGS } = await import("../src/settings/settings.ts");
const { windowFrameOf } = await import("../src/settings/appearance.ts");

const AGENTS = {
  windows: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
  mac: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15",
  linux: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15",
};

const row = (userAgent: string) =>
  renderToStaticMarkup(createElement(FieldRow, { field: windowFrameField(userAgent), value: "system", onChange: () => {} }));

const offered = (userAgent: string) => {
  const { control } = windowFrameField(userAgent);
  return control.type === "select" ? control.options.map((option) => option.label) : [];
};

test("Appearance has Window frame, System by default, with Imperium on Windows and macOS only", () => {
  assert.equal(FIELDS.find((field) => field.key === "windowFrame")?.section, "appearance");
  assert.equal(DEFAULT_SETTINGS.windowFrame, "system");
  assert.deepEqual(offered(AGENTS.windows), ["System", "Imperium"]);
  assert.deepEqual(offered(AGENTS.mac), ["System", "Imperium"]);
  assert.deepEqual(offered(AGENTS.linux), ["System"]);
  assert.match(row(AGENTS.linux), /Window frame/);
  assert.match(row(AGENTS.linux), /Only the system frame is offered here: on Linux/);
  assert.match(row(AGENTS.windows), /Applies at the next start\./);
  assert.doesNotMatch(row(AGENTS.windows), /Only the system frame/);
});

test("an unknown saved frame reads as the system frame", () => {
  for (const odd of [undefined, null, "", "Imperium", "later", true]) assert.equal(windowFrameOf(odd), "system", String(odd));
  assert.equal(windowFrameOf("imperium"), "imperium");
});

type Props = { label?: string; onClick?: () => void; children?: ReactNode };

/** The button named `label` in an element tree, without rendering it. */
const button = (node: ReactNode, label: string): ReactElement<Props> | undefined => {
  if (Array.isArray(node)) return node.map((one) => button(one, label)).find(Boolean);
  if (!isValidElement<Props>(node)) return undefined;
  return node.props.label === label ? node : button(node.props.children, label);
};

/** A window that records what it is asked. `destroy` would close past the unsaved-edits guard. */
function stubbedWindow() {
  const calls: string[] = [];
  const call = (name: string) => async () => void calls.push(name);
  const target = {
    minimize: call("minimize"),
    toggleMaximize: call("toggleMaximize"),
    close: call("close"),
    destroy: call("destroy"),
    isMaximized: async () => false,
    onResized: async () => () => {},
  };
  return { calls, target: () => target };
}

test("minimise, maximise or restore and close are named buttons that call the window", () => {
  for (const [maximized, middle] of [[false, "Maximise"], [true, "Restore"]] as const) {
    const { calls, target } = stubbedWindow();
    const buttons = WindowButtons({ maximized, target });
    for (const label of ["Minimise", middle, "Close"]) button(buttons, label)!.props.onClick!();
    // Close asks the window to close, as the system's button does, so CloseGuard answers it.
    assert.deepEqual(calls, ["minimize", "toggleMaximize", "close"]);
    const html = renderToStaticMarkup(createElement(WindowButtons, { maximized, target }));
    for (const label of ["Minimise", middle, "Close"]) assert.match(html, new RegExp(`<button[^>]*type="button"[^>]*aria-label="${label}"`));
    assert.doesNotMatch(html, /tabindex="-1"|disabled/);
  }
  const guard = readFileSync(new URL("../src/editor/CloseGuard.tsx", import.meta.url), "utf8");
  assert.match(guard, /onCloseRequested/);
});

test("the page knows its frame only from what the shell said", () => {
  assert.equal(frameInEffect({}), null);
  assert.equal(frameInEffect({ __IMPERIUM_WINDOW_FRAME__: "linux" }), null);
  assert.equal(frameInEffect({ __IMPERIUM_WINDOW_FRAME__: "windows" }), "windows");
  assert.equal(frameInEffect({ __IMPERIUM_WINDOW_FRAME__: "mac" }), "mac");
  assert.deepEqual(dragRegion(null), {});
});

type Element = ReactElement<Record<string, unknown> & { children?: ReactNode }>;

/** Every element of the title bar's own tree; its child components are not drawn. */
const elements = (node: ReactNode): Element[] => {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!isValidElement<Element["props"]>(node)) return [];
  return [node, ...elements(node.props.children)];
};

/** The main window's title bar, for a window built with `frame`. */
function titlebar(frame: string | undefined): Element[] {
  const page = globalThis as { __IMPERIUM_WINDOW_FRAME__?: string };
  page.__IMPERIUM_WINDOW_FRAME__ = frame;
  const nothing = () => {};
  const state = {
    status: { kind: "connecting" },
    updates: {},
    layout: { projectLayout: false, repoLayout: null, shapes: { overrides: {}, repo: null } },
    envs: { envId: null },
    fold: { narrow: false, setSheet: nothing, sidebarButton: { current: null } },
    settingsModel: { settings: DEFAULT_SETTINGS },
    overlays: {},
    failures: {},
  };
  const view = { navPanels: [], morePanels: [], openSheet: null };
  try {
    return elements(Titlebar({ state, view, approvalsWaiting: false, environmentName: null, startTour: nothing } as never));
  } finally {
    delete page.__IMPERIUM_WINDOW_FRAME__;
  }
}

/** The elements that carry the drag attribute. */
const dragged = (bar: Element[]) => bar.filter((element) => "data-tauri-drag-region" in element.props);

test("with Imperium's frame the bar's empty parts drag, and no button, menu or input does", () => {
  for (const frame of ["windows", "mac"]) {
    const found = dragged(titlebar(frame));
    assert.deepEqual(
      found.map((element) => [element.type, element.props.className]),
      [["header", "titlebar"], ["strong", "brand"], ["span", "muted connection"], ["span", "spacer"]],
    );
    // Bare: a press on something inside one of them (a button, a menu) does not drag.
    for (const element of found) assert.equal(element.props["data-tauri-drag-region"], "");
  }
});

test("the window buttons come with the Windows frame alone", () => {
  const buttons = (bar: Element[]) => bar.filter((element) => element.type === WindowControls).length;
  assert.equal(buttons(titlebar("windows")), 1);
  const mac = titlebar("mac");
  assert.equal(buttons(mac), 0);
  assert.equal(mac[0].props["data-frame"], "mac");
  const system = titlebar(undefined);
  assert.equal(buttons(system), 0);
  assert.equal(system[0].props["data-frame"], undefined);
  assert.deepEqual(dragged(system), []);
});

/** The declarations of the title bar stylesheet's rule that has `selector` in its selector list. */
function declared(selector: string): string {
  const css = readFileSync(new URL("../src/styles/shell/titlebar.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  for (const [, list, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    // A comma inside :not() or :has() does not end a selector.
    const selectors = list.split(/,(?![^()]*\))/).map((one) => one.trim());
    if (selectors.includes(selector)) return body.replace(/\s+/g, " ").trim();
  }
  return "";
}

test("with Imperium's frame a dialog's scrim starts below the title bar", () => {
  assert.equal(
    declared(":root:has(.titlebar[data-frame]) .settings-backdrop"),
    "top: var(--titlebar-bottom, calc(var(--pane-gap) + var(--panel-header-h)));",
  );
});

test("behind a dialog only the window buttons and the drag region of the bar take the pointer", () => {
  assert.equal(
    declared(":root:has(.settings-backdrop) .titlebar[data-frame] > :not(.window-controls, [data-tauri-drag-region])"),
    "pointer-events: none;",
  );
});

test("the tour's scrim is cut open over the window buttons", () => {
  const cut = declared(':root:has(.titlebar[data-frame="windows"]) .tour-backdrop');
  assert.match(cut, /^clip-path: polygon\(/);
  assert.match(cut, /calc\(100% - var\(--window-controls-room, 0px\)\) var\(--titlebar-bottom, 0px\)/);
});

test("the title bar's room is measured, follows its size and is taken back", () => {
  const said = new Map<string, string>();
  const root = {
    style: {
      setProperty: (name: string, value: string | null) => void said.set(name, value ?? ""),
      removeProperty: (name: string) => (said.delete(name), ""),
    },
  };
  let bottom = 44;
  const bar = {
    getBoundingClientRect: () => ({ bottom }),
    querySelector: () => ({ getBoundingClientRect: () => ({ left: 900 }) }),
  } as unknown as Element;
  let changed = () => {};
  let watched: unknown = null;
  class Observer {
    constructor(callback: () => void) {
      changed = callback;
    }
    observe(target: Element) {
      watched = target;
    }
    disconnect() {
      watched = null;
    }
  }
  const stop = followTitlebar(bar, root, () => 1000, Observer);
  assert.equal(watched, bar);
  assert.deepEqual([...said], [["--titlebar-bottom", "44px"], ["--window-controls-room", "100px"]]);
  bottom = 76;
  changed();
  assert.equal(said.get("--titlebar-bottom"), "76px");
  stop();
  assert.equal(watched, null);
  assert.equal(said.size, 0);
});

test("the title bar is measured with Imperium's frame alone", () => {
  const measured = (bar: Element[]) => bar.filter((element) => element.type === TitlebarRoom).length;
  assert.equal(measured(titlebar("windows")), 1);
  assert.equal(measured(titlebar("mac")), 1);
  assert.equal(measured(titlebar(undefined)), 0);
});

test("the room for the macOS traffic lights holds in a narrow window too", () => {
  // .app[data-narrow] .titlebar sets padding-inline (sheets.css) and outranks the frame's rule alone.
  assert.equal(declared('.app[data-narrow] .titlebar[data-frame="mac"]'), "padding-left: 76px;");
  assert.equal(declared('.titlebar[data-frame="mac"]'), "padding-left: 76px;");
});

// The Files panel's state: the roots of the open session, the file open in each session, what was
// read of it, and the ways it is read again (a finished `write_file` or `edit_file` that names it,
// the window gaining focus, *Refresh*). A read whose `etag` is the one on screen changes nothing.
// The panel follows the open session: switching away and back returns to the file that session
// had open. Nothing is read while the panel is closed or the daemon is away; the content on screen
// stays, and is read again when the connection returns.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import type { DaemonClient, SessionState } from "@imperium/client";
import type { LangCheckResult, LangStatusResult } from "@imperium/protocol";
import type { Check } from "../editor/lang/builtinChecks.ts";
import { pausedFound } from "../editor/lang/pausedList.ts";
import { placeIn } from "../editor/lang/places.ts";
import { watchLanguage } from "../editor/lang/problemStore.ts";
import type { Request } from "../editor/lang/extension.ts";
import { editorDoc, setSessionTabs } from "../editor/tabStore.ts";
import { withTab } from "../editor/tabs.ts";
import { appBridge } from "../daemon/userCall.ts";
import { openAt } from "./openAt.ts";
import type { ConfigDescribeResult, ConfigEntry } from "@imperium/protocol";
import type { FileRoot, FilesListResult, FilesBaselineResult, FileStat, FilesStatResult, FilesRootsResult, SessionFile, SessionFilesResult } from "@imperium/protocol";

import {
  absolutePath,
  finishedEdits,
  locate,
  namesFile,
  readFile,
  type ReadResult,
  splitPath,
  type FileView,
} from "./content.ts";
import { withAttachedDaemon } from "../daemon/userCall.ts";
import { createLinkResolver, setLinkResolver } from "../sessions/links.ts";
import { fileCaller } from "./caller.ts";
import { useChanged } from "./changed.ts";
import { hasOpenRequest, openDiff, takeOpenRequest, onOpenRequest } from "./openAt.ts";
import { nodeKey } from "./tree.ts";
import { useTree, type TreeModel } from "./treeState.ts";
import type { ViewerApi, ViewerTarget } from "./viewer.tsx";

/** The file a session has open, and where to bring the view. */
export type Target = { root: number; path: string; line?: number; column?: number; key: number };

export type Shown =
  | { kind: "none" }
  | { kind: "loading" }
  | { kind: "error"; message: string }
  /** `root` and `path` name the file `view` was read from. */
  | { kind: "file"; root: number; path: string; view: FileView };

export type CopyKind = "absolute" | "relative";

export type FilesModel = {
  /** Whether a session is open, and the daemon is there to ask. */
  sessionId: string | null;
  /** The built-in checks of a text (66/E10a), when the daemon is there. */
  check?: Check;
  /** The session's folders, once read. */
  roots: FileRoot[] | null;
  /** The settings, and the app's way to the language servers; none outside the app. */
  lang: { entries: ConfigEntry[]; request?: Request };
  connected: boolean;
  rootsError: string | null;
  retryRoots(): void;
  target: Target | null;
  shown: Shown;
  /** The open file's root, name and folder, for the header line. */
  file: { root: FileRoot; path: string; name: string; folder: string } | null;
  /** The session changed the open file: `showDiff` opens the Review panel at it. */
  changed: boolean;
  showDiff(): void;
  /** Reading the open file again failed; the last content stays on screen. */
  refreshError: string | null;
  refreshing: boolean;
  /** What the last copy or reveal did, said once: `Copied the path.` or a failure. */
  copied: { ok: boolean; text: string } | null;
  /** The editor's target for a line request. */
  viewerTarget: ViewerTarget | null;
  /** The folders of the session, and the key of the file on screen in them. */
  tree: TreeModel;
  openKey: string | null;
  /** Opens a file from the tree; `focusViewer` moves the keyboard to the viewer once it shows the file. */
  openFromTree(root: number, path: string, focusViewer: boolean): void;
  /** Quick open over the session's files. */
  search(query: string, limit: number): Promise<SessionFilesResult>;
  /** Opens a quick-open match; the text of the problem when it cannot be opened. */
  choose(file: SessionFile, line?: number, column?: number): string | null;
  open(root: number, path: string, line?: number, column?: number): void;
  refresh(): void;
  retry(): void;
  /** The text of a file before the session changed it. */
  baseline(root: number, path: string): Promise<FilesBaselineResult>;
  /** A fresh read of one file, for the review of a language server's edits. */
  read(root: number, path: string): Promise<ReadResult>;
  /** What is at the path now, with its hash. */
  stat(root: number, path: string): Promise<FileStat | undefined>;
  copy(kind: CopyKind): void;
  /** Whether *Reveal in folder* can run: only in the desktop app, through its own `reveal_file`. */
  canReveal: boolean;
  /** The files are a server's, so no folder of this computer holds them. */
  onServer: boolean;
  /** Shows the open file selected in the system file manager. */
  reveal(): void;
  /** Reads the open file and the listed folders again. */
  refreshAll(): void;
  setViewerApi(api: ViewerApi | null): void;
  find(): void;
  goToLine(): void;
};

const failureText = (failure: unknown): string => (failure instanceof Error ? failure.message : String(failure));

/** Everything read for one session; a switch to another session starts from nothing. */
type Held = {
  sessionId: string | null;
  roots: FileRoot[] | null;
  rootsError: string | null;
  shown: Shown;
  refreshError: string | null;
  refreshing: boolean;
};
const NOTHING: Held = { sessionId: null, roots: null, rootsError: null, shown: { kind: "none" }, refreshError: null, refreshing: false };

export function useFiles({ session, client, active }: { session: SessionState | null; client: DaemonClient | null; active: boolean }): FilesModel {
  const sessionId = session?.summary.session_id ?? null;
  const connected = client !== null;
  const check = useMemo<Check | undefined>(
    () => (client ? (path, text) => client.call<LangCheckResult>("lang.check", { path, text }) : undefined),
    [client],
  );
  /** `files.*` are the user's own calls (caller.ts). */
  const own = useMemo(() => (client ? fileCaller(client) : null), [client]);
  const [held, setHeld] = useState<Held>(NOTHING);
  const [copied, setCopied] = useState<{ ok: boolean; text: string } | null>(null);
  const [, bump] = useState(0);
  const [rootsAttempt, setRootsAttempt] = useState(0);
  const keys = useRef(0);
  const sequence = useRef(0);
  const viewer = useRef<ViewerApi | null>(null);
  /** The keyboard moves to the viewer when it next shows a file (Enter in the tree). */
  const focusViewer = useRef(false);
  /** The file each session had open, by session id: the panel follows the open session. */
  const remembered = useRef(new Map<string, Target>());
  /** What is on screen: which file, and its etag. */
  const onScreen = useRef<{ sessionId: string; root: number; path: string; etag: string } | null>(null);
  const sessionRef = useRef(sessionId);
  sessionRef.current = sessionId;

  // What was read for another session is not this one's.
  const mine: Held = held.sessionId === sessionId ? held : { ...NOTHING, sessionId };
  const { roots, rootsError, refreshError, refreshing } = mine;
  const target = sessionId ? (remembered.current.get(sessionId) ?? null) : null;
  // Another file was just opened and is not read yet: the last file's text must not be taken for
  // its text, not even for one render (the editor makes its buffer from what is shown).
  const other = mine.shown.kind === "file" && target !== null && (mine.shown.root !== target.root || mine.shown.path !== target.path);
  const shown: Shown = other ? { kind: "loading" } : mine.shown;
  const shownRef = useRef(shown);
  shownRef.current = shown;
  const targetRef = useRef(target);
  targetRef.current = target;

  /** Changes what is held for `id`, unless the panel has moved to another session since. */
  const update = useCallback((id: string, patch: Partial<Held>) => {
    if (sessionRef.current !== id) return;
    setHeld((old) => ({ ...(old.sessionId === id ? old : { ...NOTHING, sessionId: id }), ...patch }));
  }, []);

  useEffect(() => {
    sequence.current += 1;
    onScreen.current = null;
  }, [sessionId]);

  // The links of the open session's transcript and Review rows are placed through it.
  useEffect(() => {
    setLinkResolver(own && sessionId ? createLinkResolver(own, sessionId) : null);
    return () => setLinkResolver(null);
  }, [own, sessionId]);

  useEffect(() => {
    if (!active || !own || !sessionId || roots !== null) return;
    let live = true;
    own
      .call<FilesRootsResult>("files.roots", { session_id: sessionId })
      .then((result) => live && update(sessionId, { roots: result.roots, rootsError: null }))
      .catch((failure: unknown) => live && update(sessionId, { rootsError: failureText(failure) }));
    return () => {
      live = false;
    };
  }, [active, own, sessionId, roots, rootsAttempt, update]);

  // A project whose language servers are still paused says so again when its files are shown.
  useEffect(() => {
    if (!client || roots === null) return;
    let live = true;
    for (const root of roots) {
      if (root.kind === "scratch") continue;
      client
        .call<LangStatusResult>("lang.status", { path: root.path })
        .then((status) => live && status.paused && pausedFound(status.paused))
        // An older daemon has no such method; there is then nothing to show.
        .catch(() => {});
    }
    return () => {
      live = false;
    };
  }, [client, roots]);

  const [entries, setEntries] = useState<ConfigEntry[]>([]);
  const request = useMemo<Request | undefined>(() => {
    const bridge = appBridge();
    if (!bridge.inside) return undefined;
    return (method, params) => withAttachedDaemon(bridge.invoke)("lang_request", { method, params });
  }, []);
  useEffect(() => {
    let live = true;
    setEntries([]);
    client
      ?.call<ConfigDescribeResult>("config.describe", {})
      .then((result) => live && setEntries(result.entries))
      // Unreadable settings leave the language servers off.
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [client, sessionId]);
  const lang = useMemo(() => ({ entries, request }), [entries, request]);
  const rootsRef = useRef(roots);
  rootsRef.current = roots;
  useEffect(() => {
    if (!client) return;
    // `lang.show_document` opens a tab behind the current one; only a focus the user's own action
    // allows brings it to the front.
    return watchLanguage(client, (document) => {
      const place = placeIn(rootsRef.current ?? [], document.path);
      const session = sessionRef.current;
      if (!place || !session) return;
      const line = document.line == null ? undefined : document.line + 1;
      if (document.take_focus) return openAt(place.root, place.path, line);
      const tabs = withTab(editorDoc().sessions[session] ?? [], { ...place, ...(line ? { line } : {}) }, () => true);
      if (tabs) setSessionTabs(session, tabs);
    });
  }, [client]);

  /** Reads the file again, showing a loading state when it is not the one already on screen. */
  const read = useCallback(
    async (wanted: Target) => {
      if (!own || !sessionId) return;
      const ticket = (sequence.current += 1);
      const screen = onScreen.current;
      const same = screen !== null && screen.sessionId === sessionId && screen.root === wanted.root && screen.path === wanted.path && shownRef.current.kind === "file";
      if (!same) update(sessionId, { shown: { kind: "loading" } });
      update(sessionId, { refreshing: true });
      try {
        const result = await readFile(own, sessionId, wanted.root, wanted.path, same ? screen.etag : null);
        if (ticket !== sequence.current) return;
        if (result.status === "read") {
          onScreen.current = { sessionId, root: wanted.root, path: wanted.path, etag: result.etag };
          update(sessionId, { shown: { kind: "file", root: wanted.root, path: wanted.path, view: result.view }, refreshError: null, refreshing: false });
        } else update(sessionId, { refreshError: null, refreshing: false });
      } catch (failure) {
        if (ticket !== sequence.current) return;
        if (same) update(sessionId, { refreshError: failureText(failure), refreshing: false });
        else {
          onScreen.current = null;
          update(sessionId, { shown: { kind: "error", message: failureText(failure) }, refreshing: false });
        }
      }
    },
    [own, sessionId, update],
  );

  // Open (or read again) when the target, the session, the panel or the connection changes.
  useEffect(() => {
    if (!active || !client || !sessionId || !target) return;
    void read(target);
    // `target.line` and `target.column` only move the view.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, client, sessionId, target?.root, target?.path, target?.key, read]);

  const open = useCallback(
    (root: number, path: string, line?: number, column?: number) => {
      if (!sessionId) return;
      const next: Target = { root, path, ...(line !== undefined ? { line } : {}), ...(column !== undefined ? { column } : {}), key: (keys.current += 1) };
      remembered.current.set(sessionId, next);
      bump((n) => n + 1);
      setCopied(null);
    },
    [sessionId],
  );

  // Requests from `openAt`: taken when the panel is on screen and a session is open.
  useEffect(() => {
    if (!active || !sessionId) return;
    const take = () => {
      const request = takeOpenRequest();
      if (request) open(request.root, request.path, request.line, request.column);
    };
    if (hasOpenRequest()) take();
    return onOpenRequest(take);
  }, [active, sessionId, open]);

  const refresh = useCallback(() => {
    const current = targetRef.current;
    if (current) void read(current);
  }, [read]);

  // Window focus: the file may have changed while the user was elsewhere.
  useEffect(() => {
    if (!active || !target) return;
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [active, target, refresh]);

  // A finished `write_file` or `edit_file` that names the open file.
  const edits = useMemo(() => finishedEdits(session?.entries ?? []), [session?.entries]);
  const seen = useRef<{ sessionId: string | null; count: number }>({ sessionId: null, count: 0 });
  useEffect(() => {
    const before = seen.current;
    seen.current = { sessionId, count: edits.length };
    if (before.sessionId !== sessionId || edits.length <= before.count) return;
    const current = targetRef.current;
    const root = current && roots?.find((candidate) => candidate.index === current.root);
    if (!current || !root) return;
    if (edits.slice(before.count).some((edit) => namesFile(edit.path, root, current.path))) refresh();
  }, [edits, sessionId, roots, refresh]);

  const edited = useMemo(() => edits.map((edit) => edit.path), [edits]);
  const list = useMemo(
    () =>
      own && sessionId
        ? (root: number, path: string, showIgnored: boolean) =>
            own.call<FilesListResult>("files.list", { session_id: sessionId, root, path, ...(showIgnored ? { show_ignored: true } : {}) })
        : null,
    [own, sessionId],
  );
  const tree = useTree({ sessionId, roots, list, active, edited });

  const openFromTree = useCallback(
    (root: number, path: string, focus: boolean) => {
      const current = targetRef.current;
      const same = current !== null && current.root === root && current.path === path && shownRef.current.kind === "file";
      if (same) {
        if (focus) viewer.current?.focus();
        return;
      }
      focusViewer.current = focus;
      open(root, path);
    },
    [open],
  );

  // Enter in the tree: once the file asked for is on screen, the keyboard moves to its text. A file
  // with no text view, or a read that failed, drops the request.
  useEffect(() => {
    if (!focusViewer.current || shown.kind === "none" || shown.kind === "loading") return;
    const screen = onScreen.current;
    const wanted = targetRef.current;
    if (shown.kind === "file" && !(screen && wanted && screen.root === wanted.root && screen.path === wanted.path)) return;
    focusViewer.current = false;
    if (shown.kind === "file" && shown.view.kind === "text") viewer.current?.focus();
  }, [shown]);

  const search = useCallback(
    (query: string, limit: number): Promise<SessionFilesResult> => {
      if (!client || !sessionId) return Promise.reject(new Error("The daemon is not connected."));
      return client.call<SessionFilesResult>("session.files", { session_id: sessionId, query, limit });
    },
    [client, sessionId],
  );

  const choose = useCallback(
    (file: SessionFile, line?: number, column?: number): string | null => {
      if (!roots) return "The session's folders have not loaded yet.";
      const place = locate(roots, file);
      if (!place) return "That file is not in a folder the viewer can read.";
      open(place.root, place.path, line, column);
      return null;
    },
    [roots, open],
  );

  const root = target && roots ? roots.find((candidate) => candidate.index === target.root) : undefined;
  const file = useMemo(() => (target && root ? { root, path: target.path, ...splitPath(target.path) } : null), [target, root]);

  const fullPath = file ? absolutePath(file.root, file.path) : null;
  const changed = useChanged(client, sessionId, session?.busy ?? false, active ? fullPath : null);

  const copy = useCallback(
    (kind: CopyKind) => {
      if (!file) return;
      const text = kind === "absolute" ? absolutePath(file.root, file.path) : file.path;
      const done = kind === "absolute" ? "Copied the path." : "Copied the relative path.";
      const write = navigator.clipboard?.writeText(text);
      if (!write) {
        setCopied({ ok: false, text: "Copying is not available here. Select the path in the file header instead." });
        return;
      }
      write.then(
        () => setCopied({ ok: true, text: done }),
        () => setCopied({ ok: false, text: "Could not copy. Allow clipboard access for the app and try again." }),
      );
    },
    [file],
  );
  const canReveal = isTauri();
  const reveal = useCallback(() => {
    if (!file || !sessionId || !canReveal) return;
    // The app checks the path against the session's folders itself (src-tauri/src/reveal.rs).
    withAttachedDaemon(invoke)("reveal_file", { sessionId, root: file.root.index, path: file.path }).then(
      () => setCopied(null),
      (failure: unknown) => setCopied({ ok: false, text: `Could not reveal the file: ${failureText(failure)}` }),
    );
  }, [file, sessionId, canReveal]);

  // What a copy said is gone after a few seconds.
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(null), 4000);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const viewerTarget = useMemo<ViewerTarget | null>(
    () => (target && (target.line !== undefined || target.column !== undefined) ? { line: target.line, column: target.column, key: target.key } : null),
    [target],
  );

  return {
    sessionId,
    connected,
    check,
    roots,
    lang,
    rootsError,
    retryRoots: () => setRootsAttempt((n) => n + 1),
    target,
    shown,
    file,
    changed,
    showDiff: () => fullPath !== null && openDiff(fullPath),
    refreshError,
    refreshing,
    copied,
    viewerTarget,
    tree,
    openKey: target ? nodeKey(target.root, target.path) : null,
    openFromTree,
    search,
    choose,
    open,
    refresh,
    retry: refresh,
    baseline: useCallback(
      (root: number, path: string) =>
        own && sessionId
          ? own.call<FilesBaselineResult>("files.baseline", { session_id: sessionId, root, path })
          : Promise.reject(new Error("The daemon is not connected.")),
      [own, sessionId],
    ),
    read: useCallback(
      (root: number, path: string) => (own && sessionId ? readFile(own, sessionId, root, path) : Promise.reject(new Error("The daemon is not connected."))),
      [own, sessionId],
    ),
    stat: useCallback(
      async (root: number, path: string) =>
        own && sessionId ? (await own.call<FilesStatResult>("files.stat", { session_id: sessionId, files: [{ root, path }], hash: true })).files[0] : undefined,
      [own, sessionId],
    ),
    copy,
    canReveal,
    onServer: client?.daemon?.server === true,
    reveal,
    refreshAll: useCallback(() => {
      refresh();
      tree.relist();
    }, [refresh, tree.relist]),
    setViewerApi: useCallback((api: ViewerApi | null) => void (viewer.current = api), []),
    find: useCallback(() => viewer.current?.find(), []),
    goToLine: useCallback(() => viewer.current?.goToLine(), []),
  };
}

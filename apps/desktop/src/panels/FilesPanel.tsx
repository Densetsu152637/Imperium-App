// The Files panel: a file of the open session read-only, with line numbers, search and go to
// line (CodeMirror, files/viewer.tsx). The session's folders are a tree (files/treeView.tsx, listed
// a folder at a time with `files.list`), and a search box over the session's files
// (`session.files`) opens a file; `openAt` (files/openAt.ts) opens one at a line. Enter on a file in
// the tree moves the keyboard to the viewer, and Escape in the viewer moves it back to the tree. The states are drawn in the
// panel's own frame: no session, nothing open yet, reading, a read that failed, the daemon away,
// and the file kinds (text, binary, image, an image too large to show). The panel's actions
// (find, go to line, refresh, copy path) are its header's menu (files/menu.ts). A Markdown file
// shows its preview beside the source (editor/preview/, plan 66 stage E5).

import { File, FileImage, FileText, FolderOpen, Search } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { DaemonClient } from "@imperium/client";
import type { SessionFile } from "@imperium/protocol";

import { EmptyState, Notice } from "@imperium/ui";
import { LoadingState } from "../components/LoadingState";
import { MentionPicker, mentionOptionId } from "../components/MentionPicker";
import { TabStrip } from "../editor/TabStrip.tsx";
import { useThemes } from "../editor/themes/store.ts";
import { useEditorDoc } from "../editor/tabStore.ts";
import { EditorNotices } from "../editor/EditorNotices.tsx";
import { ProblemsView } from "../editor/lang/ProblemsView.tsx";
import { semanticStyle } from "../editor/lang/semantic.ts";
import { langSettings, languageOf } from "../editor/lang/server.ts";
import { openAt } from "../files/openAt.ts";
import { useEditor } from "../editor/useEditor.ts";
import { saveModes } from "../editor/lang/edits.ts";
import type { BeforeSave } from "../editor/lang/extension.ts";
import { ReviewDialog, type Review } from "../editor/lang/ReviewDialog.tsx";
import { useExternal } from "../editor/useExternal.ts";
import { useSettings } from "../settings/settings";
import { triggers } from "../settings/shortcuts.ts";
import { cutNotice, formatBytes, markerNotice, parseQuickOpen, visibleName, type FileView } from "../files/content.ts";
import { decline, trustProject, wasDeclined } from "../files/trust.ts";
import { appBridge } from "../daemon/userCall.ts";
import type { FilesModel } from "../files/useFiles.ts";
import { TreeView } from "../files/treeView.tsx";
import { Viewer } from "../files/viewer.tsx";
import { MarkdownSplit } from "../editor/preview/MarkdownSplit.tsx";
import { isMarkdownName } from "../editor/preview/paths.ts";
import type { PreviewActions } from "../editor/preview/Preview.tsx";
import { usePreviewActions } from "../editor/preview/actions.ts";

/** The most matches quick open lists. */
const QUICK_LIMIT = 50;

export function FilesPanel({ model, client, onNewSession }: { model: FilesModel; client?: DaemonClient | null; onNewSession?: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const preview = usePreviewActions(model, client ?? null);
  const tree = useRef<HTMLUListElement>(null);
  const treeId = useId();
  /** Escape in the viewer's text: the keyboard goes back to the tree's current row. */
  const toTree = () => {
    const row = tree.current?.querySelector<HTMLElement>('[role="treeitem"][tabindex="0"]');
    row?.focus();
    return row != null;
  };
  if (model.sessionId === null) {
    return (
      <div className="files">
        <EmptyState
          className="compact"
          icon={FolderOpen}
          title="No session open"
          body="The Files panel reads the folders of the open session."
          action={onNewSession && <button onClick={onNewSession}>New session</button>}
        />
      </div>
    );
  }
  return (
    <div className="files">
      <QuickOpen model={model} input={input} />
      {!model.connected && (
        <Notice tone="warn" title="Offline">
          {model.shown.kind === "file" ? "Showing the last content read. The file is read again when the connection returns." : "Files open again when the connection returns."}
        </Notice>
      )}
      {model.rootsError && (
        <Notice tone="danger" title="Could not read the session's folders" action={<button onClick={model.retryRoots}>Try again</button>}>
          {model.rootsError}
        </Notice>
      )}
      {model.tree.rows.length > 0 && <TreeView tree={model.tree} openKey={model.openKey} onOpen={model.openFromTree} treeRef={tree} idBase={treeId} />}
      <ProblemsView roots={model.roots ?? []} open={openAt} />
      <TabStrip model={model} />
      <div className="files-open">
        <Body model={model} preview={preview} focusSearch={() => input.current?.focus()} toTree={toTree} />
      </div>
    </div>
  );
}

function Body({ model, preview, focusSearch, toTree }: { model: FilesModel; preview: PreviewActions; focusSearch: () => void; toTree: () => boolean }) {
  const { shown, file } = model;
  if (shown.kind === "none") {
    return (
      <EmptyState
        className="compact"
        icon={FileText}
        title="No file open"
        body="Pick a file in the tree, or find one by name, to read it here."
        action={
          <button onClick={focusSearch} disabled={!model.connected}>
            Find a file
          </button>
        }
      />
    );
  }
  if (shown.kind === "loading") return <LoadingState label="Reading the file…" />;
  const name = file ? visibleName(file.name) : "the file";
  if (shown.kind === "error") {
    return (
      <Notice tone="danger" title={`Could not read ${name}`} action={model.connected ? <button onClick={model.retry}>Try again</button> : undefined}>
        {shown.message}
      </Notice>
    );
  }
  return (
    <>
      {file && (
        <div className="files-file">
          <span className="files-name">{name}</span>
          {file.folder && <span className="files-folder muted">{visibleName(file.folder)}</span>}
          {model.changed && (
            <>
              <span className="muted">Changed in this session</span>
              <button type="button" className="small" onClick={model.showDiff}>
                Show diff
              </button>
            </>
          )}
          {model.copied && (
            <span role={model.copied.ok ? "status" : "alert"} className={`files-copied${model.copied.ok ? " muted" : " files-copied-failed"}`}>
              {model.copied.text}
            </span>
          )}
        </div>
      )}
      {model.refreshError && (
        <Notice tone="danger" title="Could not read the file again" action={model.connected ? <button onClick={model.refresh}>Try again</button> : undefined}>
          {model.refreshError} The content below is from the last read.
        </Notice>
      )}
      <Content view={shown.view} model={model} name={name} preview={preview} toTree={toTree} />
    </>
  );
}

function TextContent({
  view,
  model,
  name,
  preview,
  toTree,
  previewShown,
  setPreviewShown,
}: {
  view: Extract<FileView, { kind: "text" }>;
  model: FilesModel;
  name: string;
  preview: PreviewActions;
  toTree: () => boolean;
  previewShown: boolean;
  setPreviewShown: (change: (on: boolean) => boolean) => void;
}) {
  const file = model.file;
  const shortcuts = useSettings().shortcuts;
  const editor = useEditor(
    {
      sessionId: model.sessionId ?? "",
      root: file?.root.index ?? 0,
      path: file?.path ?? "",
      text: view.text,
      disk: view.disk,
      encoding: view.encoding,
      cut: view.cut !== null,
      onServer: model.onServer,
    },
    { reread: model.refresh, baseline: model.baseline },
  );
  const prefs = useEditorDoc().prefs;
  const rootPath = file?.root.path;
  const filePath = file?.path;
  const { entries, request } = model.lang;
  const [review, setReview] = useState<Review | null>(null);
  const [saveNote, setSaveNote] = useState<string | null>(null);
  const beforeSave = useRef<BeforeSave | null>(null);
  const server = useMemo(() => {
    if (!model.sessionId || !request || !rootPath || !filePath) return undefined;
    const settings = langSettings(entries, filePath);
    if (!settings.enabled) return undefined;
    return { sessionId: model.sessionId, path: `${rootPath.replace(/[\\/]$/, "")}/${filePath}`,
      request,
      settings,
      onSave: saveModes(entries, languageOf(filePath)),
      review: setReview,
      bind: (run: BeforeSave | null) => void (beforeSave.current = run),
    };
  }, [model.sessionId, request, rootPath, filePath, entries]);
  const theme = useThemes().find((one) => one.id === prefs.theme);
  const colours = theme?.colours;
  const semanticMode = server?.settings.semantic ?? "off";
  const semantic = useMemo(() => semanticStyle(semanticMode, theme, languageOf(filePath ?? "")), [semanticMode, theme, filePath]);
  // Auto save, off unless chosen; a file that would ask for a confirmation waits for the user.
  const autoSave = prefs.autoSave && editor.dirty;
  const latestSave = useRef(editor.save);
  latestSave.current = editor.save;
  const shown = useRef("");
  shown.current = `${rootPath}/${filePath}`;
  // A save first fixes and formats as the user chose. An auto save writes only what needs no question.
  const runSave = async (explicit: boolean, write: boolean) => {
    const at = shown.current;
    setSaveNote(null);
    const note = editor.reason === null && beforeSave.current ? await beforeSave.current(explicit) : null;
    if (shown.current !== at) return;
    setSaveNote(note);
    if (write) latestSave.current();
  };
  useEffect(() => {
    if (!autoSave) return;
    const timer = window.setTimeout(() => void runSave(false, editor.auto), 1000);
    return () => window.clearTimeout(timer);
  }, [autoSave, editor.auto, editor.text]);
  useExternal(
    () => (file ? model.stat(file.root.index, file.path) : Promise.resolve(undefined)),
    editor.hash,
    model.refresh,
    editor.markGone,
  );
    const markers = markerNotice(view.markers);
    const viewer = (
        <Viewer
          key={`${model.sessionId}:${file?.root.index ?? 0}:${file?.path ?? ""}`}
          text={editor.text}
          check={model.check}
          server={server}
          semantic={semantic}
          saved={editor.saves}
          path={file?.path}
          editable={editor.reason === null}
          initial={editor.state}
          onChange={editor.change}
          onState={editor.keep}
          name={file?.name ?? ""}
          highlight={view.highlight}
          label={`Contents of ${name}`}
          target={model.viewerTarget}
          onReady={model.setViewerApi}
          onEscape={toTree}
          wrap={prefs.wordWrap}
          tabSize={prefs.tabSize}
          colours={colours}
        />
    );
    return (
      <div
        className="files-editor"
        onKeyDown={(event) => {
          if (!triggers(event.nativeEvent, shortcuts, "editor.save")) return;
          event.preventDefault();
          void runSave(true, true);
        }}
      >
        {/* The notices scroll among themselves, so that they never push the editor out. */}
        {/* Focusable, so the keyboard can scroll it. */}
        <div className="files-notices" role="group" aria-label="Notices for this file" tabIndex={0}>
          <EditorNotices key={`${model.sessionId}:${file?.root.index}:${file?.path}`} editor={editor} byAgent={model.changed} />
          {view.askTrust && file && !model.onServer && appBridge().inside && <TrustBanner key={file.root.path} folder={file.root.path} onTrusted={model.refresh} />}
          {markers && <Notice tone="warn">{markers}</Notice>}
          {view.cut && <Notice tone="info">{cutNotice(view.cut)}</Notice>}
          {view.note && <Notice tone="info">{view.note}</Notice>}
          {saveNote && <Notice tone="info">{saveNote}</Notice>}
        </div>
        {review && file && rootPath && model.sessionId && (
          <ReviewDialog review={review} sessionId={model.sessionId} root={file.root.index} rootPath={rootPath} read={model.read} onClose={() => setReview(null)} />
        )}
        {file && isMarkdownName(file.name) ? (
          <MarkdownSplit
            size={view.size}
            text={editor.text}
            name={name}
            file={{ root: file.root.index, path: file.path }}
            actions={preview}
            shown={previewShown}
            onToggle={() => setPreviewShown((on) => !on)}
          >
            {viewer}
          </MarkdownSplit>
        ) : (
          viewer
        )}
        <p className="files-status muted">
          {view.lines} {view.lines === 1 ? "line" : "lines"} · {formatBytes(view.size)} · {view.encodingName}
          {!view.highlight && " · highlighting off"}
          {editor.dirty && <span className="files-dirty"> · ● Unsaved changes</span>}
        </p>
      </div>
    );
}

function Content({ view, model, name, preview, toTree }: { view: FileView; model: FilesModel; name: string; preview: PreviewActions; toTree: () => boolean }) {
  const [previewShown, setPreviewShown] = useState(true);
  if (view.kind === "text") {
    return <TextContent view={view} model={model} name={name} preview={preview} toTree={toTree} previewShown={previewShown} setPreviewShown={setPreviewShown} />;
  }
  if (view.kind === "binary") {
    return (
      <EmptyState className="compact" icon={File} title="Binary file" body={`${view.reason} ${formatBytes(view.size)}.`} />
    );
  }
  if (view.kind === "image-large") {
    return <EmptyState className="compact" icon={FileImage} title="Image too large to show" body={`${view.note} ${formatBytes(view.size)}.`} />;
  }
  return (
    <figure className="files-image">
      <img src={view.src} alt={name} />
      <figcaption className="muted">
        {formatBytes(view.size)} · {view.mime}
        {view.note ? ` · ${view.note}` : ""}
      </figcaption>
    </figure>
  );
}

/** The search box over the session's files: a combobox whose list is the mention picker's. */
function QuickOpen({ model, input }: { model: FilesModel; input: React.RefObject<HTMLInputElement | null> }) {
  const id = useId();
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<{ query: string; files: SessionFile[]; truncated: boolean } | null>(null);
  const [index, setIndex] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const { search, sessionId, connected } = model;

  // Matches follow the typing, a moment after it stops.
  const wanted = parseQuickOpen(query);
  const matching = wanted.query;
  useEffect(() => {
    setProblem(null);
    if (matching === "" || !connected) {
      setFound(null);
      return;
    }
    let live = true;
    const timer = window.setTimeout(() => {
      search(matching, QUICK_LIMIT)
        .then((result) => {
          if (!live) return;
          setFound({ query: matching, files: result.files.filter((file) => !file.directory), truncated: result.truncated });
          setIndex(0);
        })
        .catch((failure: unknown) => live && setProblem(failure instanceof Error ? failure.message : String(failure)));
    }, 80);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [matching, search, connected]);

  // Another session has other files.
  useEffect(() => {
    setQuery("");
    setFound(null);
  }, [sessionId]);

  const files = found?.files ?? [];
  const listed = files.length > 0 && !dismissed;
  const listId = `${id}-list`;

  const choose = (file: SessionFile) => {
    const failure = model.choose(file, wanted.line, wanted.column);
    setProblem(failure);
    if (failure === null) {
      setQuery("");
      setFound(null);
    }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (files.length === 0) return;
      event.preventDefault();
      setDismissed(false);
      setIndex((at) => (event.key === "ArrowDown" ? (at + 1) % files.length : (at - 1 + files.length) % files.length));
    } else if (event.key === "Enter" && listed) {
      event.preventDefault();
      const file = files[index];
      if (file) choose(file);
    } else if (event.key === "Escape" && (query !== "" || listed)) {
      event.preventDefault();
      event.stopPropagation();
      if (listed) setDismissed(true);
      else setQuery("");
    }
  };

  return (
    <div className="files-quick">
      <div className="files-search">
        <Search aria-hidden="true" />
        <input
          ref={input}
          type="text"
          role="combobox"
          aria-label="Find a file"
          aria-autocomplete="list"
          aria-expanded={listed}
          aria-controls={listId}
          aria-activedescendant={listed ? mentionOptionId(listId, index) : undefined}
          placeholder="Find a file by name, or name:line"
          autoComplete="off"
          spellCheck={false}
          disabled={!connected}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setDismissed(false);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      {listed && <MentionPicker id={listId} label="Matching files" files={files} index={index} truncated={found?.truncated ?? false} onChoose={choose} onHover={setIndex} />}
      {found && found.query === matching && files.length === 0 && !problem && (
        <p role="status" className="files-none muted">
          No files match this search.
        </p>
      )}
      {problem && (
        <p role="alert" className="files-problem">
          {problem}
        </p>
      )}
    </div>
  );
}

/** Asks once per project whether to trust it for language services. */
function TrustBanner({ folder, onTrusted }: { folder: string; onTrusted: () => void }) {
  const [hidden, setHidden] = useState(() => wasDeclined(folder));
  const [failed, setFailed] = useState<string | null>(null);
  if (hidden) return null;
  return (
    <Notice
      tone="info"
      title="Trust this project?"
      action={
        <>
          <button
            type="button"
            onClick={() =>
              void trustProject(folder).then(
                () => {
                  setHidden(true);
                  onTrusted();
                },
                (failure: unknown) => setFailed((failure as { message?: string }).message ?? String(failure)),
              )
            }
          >
            Trust project
          </button>
          <button
            type="button"
            onClick={() => {
              decline(folder);
              setHidden(true);
            }}
          >
            Not now
          </button>
        </>
      }
    >
      {failed ?? `Language servers run code from ${visibleName(folder)}, and its .mcp.json servers may start. Only trust a project you know.`}
    </Notice>
  );
}

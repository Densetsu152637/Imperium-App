// The Agents tab of the Connectors window: the user's agent files and the selected project's,
// to read, create, edit and delete. The files are the ones sessions read (docs/06-extensibility.md,
// Named agents); the daemon checks a file before it writes it and the editor shows what it found.
// A project's files are repository content: they are listed and may be edited, but sessions load
// them only for a trusted project, and the list says so. Saves and deletes go through the app's
// own connection (userCaller): the daemon answers them only to the user's own process.

import { ArrowLeft, Bot, Pencil, Plus, Trash } from "lucide-react";
import { useEffect, useMemo, useSyncExternalStore, type ReactNode } from "react";
import { Badge, EmptyState, Notice } from "@imperium/ui";
import { Field } from "../components/Field";
import { Menu } from "../components/Menu";
import { LoadingState, Spinner } from "../components/LoadingState";
import type { DaemonClient } from "@imperium/client";
import { userCaller } from "../daemon/userCall";
import { ServerUnavailable } from "../shared/ServerUnavailable";
import {
  AgentFilesModel,
  filesOf,
  fileToWrite,
  isDirty,
  keyOf,
  matches,
  notLoadedReason,
  plain,
  summary,
  type AgentFilesState,
} from "./model";
import type { AgentFileEntry, AgentFileScope } from "@imperium/protocol";

export function AgentFilesView({ client, environment, query }: { client: DaemonClient | null; environment: string | null; query: string }) {
  const model = useMemo(() => (client ? new AgentFilesModel({ read: client, write: userCaller }, environment) : null), [client, environment]);
  useEffect(() => {
    void model?.load();
  }, [model]);
  if (!model) return <EmptyState icon={Bot} title="Not connected" body="Connect to Imperium Core to manage agent files." />;
  return <Loaded model={model} query={query} readOnly={client?.daemon?.server === true} />;
}

function Loaded({ model, query, readOnly }: { model: AgentFilesModel; query: string; readOnly: boolean }) {
  const state = useSyncExternalStore(model.subscribe, model.getSnapshot);
  const editing = state.editor !== null;
  // Escape steps back from the editor, as in the other forms, instead of closing the window with
  // the file half written. Captured, so it runs before the dialog's own Escape.
  useEffect(() => {
    if (!editing) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      model.discard();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [editing, model]);
  if (state.editor) return <EditorForm model={model} state={state} />;
  if (!state.list) {
    return state.error ? (
      <Notice tone="danger" className="connectors-notice">
        {state.error}
      </Notice>
    ) : (
      <LoadingState />
    );
  }
  const { list } = state;
  return (
    <>
      {readOnly && <ServerUnavailable>A server saves and deletes agent files for no connection. Edit the files on the server.</ServerUnavailable>}
      {state.error && (
        <Notice tone="danger" className="connectors-notice">
          {state.error}
        </Notice>
      )}
      <FileSection
        id="user-agent-files"
        title="Your agents"
        note={
          <>
            Files in <code>{list.user_dir}</code>. Any session can delegate to them by name.
          </>
        }
        scope="user"
        files={filesOf(list, "user").filter((file) => matches(query, file))}
        total={filesOf(list, "user").length}
        model={model}
        state={state}
        readOnly={readOnly}
      />
      {list.project_dir && (
        <FileSection
          id="project-agent-files"
          title="This project"
          note={
            list.project_trusted ? (
              <>
                Files in <code>.claude/agents</code> and <code>.imperium/agents</code> of <code>{list.project_dir}</code>. This folder is trusted, so
                sessions load them.
              </>
            ) : (
              <>
                Files in <code>.claude/agents</code> and <code>.imperium/agents</code> of <code>{list.project_dir}</code>. They come from the
                repository, so sessions load none of them until you add the folder to <code>mcp.trusted_projects</code> in Settings.
              </>
            )
          }
          scope="project"
          files={filesOf(list, "project").filter((file) => matches(query, file))}
          total={filesOf(list, "project").length}
          model={model}
          state={state}
          readOnly={readOnly}
        />
      )}
      {list.problems.length > 0 && (
        <section className="connectors-section">
          <h3>Problems</h3>
          {list.problems.map((problem) => (
            <Notice key={problem} tone="warn" className="connectors-notice">
              {plain(problem)}
            </Notice>
          ))}
        </section>
      )}
    </>
  );
}

function FileSection({
  id,
  title,
  note,
  scope,
  files,
  total,
  model,
  state,
  readOnly,
}: {
  id: string;
  title: string;
  note: ReactNode;
  scope: AgentFileScope;
  files: AgentFileEntry[];
  total: number;
  model: AgentFilesModel;
  state: AgentFilesState;
  /** The files are a server's, which takes no change to them from a connection. */
  readOnly: boolean;
}) {
  return (
    <section className="connectors-section" aria-labelledby={`${id}-heading`}>
      <div className="connectors-section-head">
        <h3 id={`${id}-heading`}>{title}</h3>
        {!readOnly && (
          <button className="small" onClick={() => model.startNew(scope)}>
            <Plus aria-hidden="true" /> New agent
          </button>
        )}
      </div>
      <p className="connectors-note">{note}</p>
      {total === 0 ? (
        <EmptyState
          icon={Bot}
          title={scope === "user" ? "No agent files yet" : "No agent files in this project"}
          body="An agent file names a helper the main agent can delegate to, with its own instructions and, if you like, a narrower set of tools."
          action={
            readOnly ? undefined : (
              <button className="primary" onClick={() => model.startNew(scope)}>
                New agent
              </button>
            )
          }
        />
      ) : files.length === 0 ? (
        <p className="connectors-note">No agent files match the search.</p>
      ) : (
        <ul className="connector-rows">
          {files.map((file) => (
            <FileRow key={keyOf(file)} file={file} model={model} confirming={state.confirming === keyOf(file)} readOnly={readOnly} />
          ))}
        </ul>
      )}
    </section>
  );
}

function FileRow({ file, model, confirming, readOnly }: { file: AgentFileEntry; model: AgentFilesModel; confirming: boolean; readOnly: boolean }) {
  const shown = plain(file.name) || file.file;
  const reason = notLoadedReason(file);
  return (
    <li className="connector-row agent-file-row" data-enabled={file.loaded}>
      <Bot className="agent-file-icon" aria-hidden="true" />
      <div className="connector-row-title">
        <strong>{shown}</strong>
        <Badge title={file.path}>{file.folder}/{file.file}</Badge>
        {file.problem && <Badge tone="danger">Cannot be used</Badge>}
        {!file.loaded && !file.problem && <Badge tone="warn">Not loaded</Badge>}
        {file.model && <Badge tone="accent">{plain(file.model)}</Badge>}
        {file.tools && <Badge title={file.tools.join(", ")}>{file.tools.length === 0 ? "No tools" : `${file.tools.length} tool${file.tools.length === 1 ? "" : "s"}`}</Badge>}
      </div>
      <div className="connector-row-actions">
        {readOnly ? null : file.editable ? (
          <>
            <button className="small" onClick={() => model.open(file)}>
              <Pencil aria-hidden="true" /> {file.scope === "user" || file.problem ? "Edit" : "View and edit"}
            </button>
            <Menu
              label={`More for ${shown}`}
              items={[{ label: "Delete", icon: Trash, danger: true, onSelect: () => model.askDelete(file) }]}
            />
          </>
        ) : (
          <Badge title="Its name is one the app does not write or delete, such as a Windows device name.">Read only</Badge>
        )}
      </div>
      <div className="connector-row-detail">
        <p className="skill-description">{summary(file)}</p>
        {reason && <p className="connectors-note">{reason}</p>}
        {file.ignored_keys.length > 0 && <p className="connectors-note">Ignored front matter: {file.ignored_keys.map(plain).join(", ")}.</p>}
        {confirming && (
          <div className="connector-confirm" role="alertdialog" aria-label={`Delete ${shown}`}>
            <span>
              Delete <code>{file.path}</code>? This cannot be undone.
            </span>
            <button className="danger small" onClick={() => void model.confirmDelete()}>
              Delete
            </button>
            <button className="small" onClick={() => model.cancelDelete()}>
              Cancel
            </button>
          </div>
        )}
      </div>
    </li>
  );
}

function EditorForm({ model, state }: { model: AgentFilesModel; state: AgentFilesState }) {
  const editor = state.editor!;
  const existing = editor.existing;
  const untrusted = editor.scope === "project" && !state.list?.project_trusted;
  const where = editor.scope === "user" ? "Your agents" : "This project";
  return (
    <form
      className="connector-form"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        void model.save();
      }}
    >
      <button type="button" className="ghost back" onClick={() => model.discard()}>
        <ArrowLeft aria-hidden="true" /> Back
      </button>
      <div className="connector-form-head">
        <Bot aria-hidden="true" />
        <div>
          <h3>{existing ? `Edit ${plain(existing.name) || existing.file}` : "New agent"}</h3>
          <div className="connector-form-subtitle">{where}</div>
        </div>
      </div>
      {untrusted && (
        <Notice tone="warn">Sessions do not load this project's agent files until the folder is in mcp.trusted_projects. Saving changes the file only.</Notice>
      )}
      {existing?.problem && (
        <Notice tone="warn" title="This file cannot be used as it is">
          {plain(existing.problem)}
        </Notice>
      )}
      {existing ? (
        <p className="connectors-note">
          <code>{existing.path}</code>
        </p>
      ) : (
        <Field label="File name" hint={`Below the agents folder; ${fileToWrite(editor) || ".md"} when left empty.`}>
          <input value={editor.file} onChange={(event) => model.setFile(event.target.value)} placeholder="reviewer.md" spellCheck={false} />
        </Field>
      )}
      <Field label="Agent file" hint="Front matter (name, description, tools, model), then the instructions the agent follows.">
        <textarea
          className="agent-file-text"
          rows={18}
          value={editor.text}
          onChange={(event) => model.setText(event.target.value)}
          spellCheck={false}
          aria-invalid={editor.problems.length > 0 ? true : undefined}
        />
      </Field>
      {editor.problems.length > 0 && (
        <Notice tone="danger" title="The file was not saved">
          <ul className="agent-file-problems">
            {editor.problems.map((problem) => (
              <li key={problem}>{plain(problem)}</li>
            ))}
          </ul>
        </Notice>
      )}
      {editor.saved && editor.problems.length === 0 && <Notice tone="ok">Saved. New sessions use it.</Notice>}
      <div className="connector-form-actions">
        <button type="button" onClick={() => model.discard()}>
          {isDirty(editor) ? "Discard" : "Close"}
        </button>
        <button type="submit" className="primary" disabled={editor.busy || (existing !== null && !isDirty(editor))}>
          {editor.busy && <Spinner />} {existing ? "Save changes" : "Create agent"}
        </button>
      </div>
    </form>
  );
}

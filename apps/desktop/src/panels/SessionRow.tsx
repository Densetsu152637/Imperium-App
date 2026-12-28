// One session row of the Projects panel: the session's title (renamed in place), its status, its age, and
// its ⋯ menu. The rest (place, model and cost, worktrees) is in the row's tooltip, on hover and on
// keyboard focus, and so is the age, which a narrow panel's row leaves out. What the row says and
// offers is worked out by the pure helpers below; the panel (NavigationPanels.tsx) owns which row
// is selected or being renamed.

import { Archive, ArchiveRestore, Download, FolderInput, Pencil, Pin, PinOff, Settings, Trash } from "lucide-react";
import type { CSSProperties, KeyboardEvent, ReactNode } from "react";

import { plain } from "../shared/plainText.ts";
import type { EnvironmentInfo } from "@imperium/protocol";

import { formatCost, sessionTitle, totals, type SessionState } from "@imperium/client";
import { Menu, type MenuItem } from "../components/Menu.tsx";
import type { SharingKind } from "../sessions/sharing.ts";
import { Tooltip } from "../components/Tooltip.tsx";
import { projectName } from "../environments/projectIcons.tsx";
import { modelAliases, modelName } from "../models/modelNames.ts";
import { agentOfSession, agentTitle, startedByNote } from "../sessions/agents.ts";
import { branchNote } from "../sessions/branches.ts";
import { deleteItem } from "../sessions/deleteSession.ts";
import { formatAgo } from "../shared/ago.ts";
import { statusText } from "./StatusBadge.tsx";

/** What a row can do to its session; the optional ones have no menu item when absent. */
export type SessionRowActions = {
  onSelect: (sessionId: string) => void;
  onSetPinned: (sessionId: string, pinned: boolean) => void;
  onSetArchived: (sessionId: string, archived: boolean) => void;
  /** Asks which project to move the session to. */
  onMove?: (sessionId: string) => void;
  onDelete?: (sessionId: string) => void;
  onRename: (sessionId: string, title: string) => void;
  onExport?: (sessionId: string, format: "markdown" | "json") => void;
  /** Opens a persistent agent's page in its environment's window. */
  onAgentSettings?: (environmentId: string, agentId: string) => void;
  onSharing?: (sessionId: string, kind: SharingKind) => void;
  /** False on a server, whose files are not this computer's. */
  canImport?: boolean;
};

/** Why a persistent agent's session is neither renamed nor archived from its row. */
export const AGENT_RENAME_REASON = "Rename the agent in Agent settings";
export const AGENT_ARCHIVE_REASON = "A persistent agent's session stays; pause or delete the agent instead";

/** What the row calls its session, and where that session works. */
type Named = { title: string; place: string; persistent: boolean };

/** The session's title and place: an environment's own agent is named after the environment. */
const nameOf = (session: SessionState, env: EnvironmentInfo | null): Named => {
  const place = env?.name ?? projectName(session.summary.project_dir);
  const persistent = !!session.summary.persistent;
  return { place, persistent, title: persistent ? agentTitle(place, agentOfSession(env, session.summary.session_id)) : sessionTitle(session) };
};

/** The row's time in words, for its tooltip: a narrow panel's row does not draw it. Null when `at` is not a time. */
export const agoLine = (at: number | null | undefined, archived: boolean, now = Date.now()): string | null => {
  const ago = formatAgo(at, now);
  return ago ? `${archived ? "Archived" : "Last active"}: ${ago}` : null;
};

/** One fact to a line, for the row's tooltip: the title first, the time last. `titleOf` names the session a branch came from. */
const hoverLines = (
  session: SessionState,
  { title, place, persistent }: Named,
  at: number | null | undefined,
  titleOf: (sessionId: string) => string | null,
): string[] =>
  [
    title,
    statusText(session),
    session.summary.open_requests ? `${session.summary.open_requests} open ${session.summary.open_requests === 1 ? "request" : "requests"}` : null,
    session.summary.away ? `Runs on ${plain(session.summary.away.computer)}` : null,
    place,
    `${session.summary.model ? modelName(modelAliases(), session.summary.model) : "No model"} · ${formatCost(totals(session.calls).costUsd)}`,
    persistent ? "Persistent: keeps its conversation across restarts" : null,
    session.summary.started_by ? startedByNote(session.summary.started_by) : null,
    branchNote(session.summary, titleOf),
    ...(session.summary.worktrees ?? []).map((tree) => `Worktree ${tree.path} (${tree.branch})`),
    agoLine(at, !!session.summary.archived),
  ].filter((line): line is string => !!line);

/** The row's tooltip: each line on its own, long paths wrapping. */
const hoverText = (lines: string[]): ReactNode =>
  lines.map((line, index) => (
    <span key={index} className="tooltip-line">
      {line}
    </span>
  ));

/** The pin, move and archive items: an archived session can only come back; an environment's agent stays where it is. */
const filingItems = (session: SessionState, persistent: boolean, actions: SessionRowActions): MenuItem[] => {
  const id = session.summary.session_id;
  if (session.summary.imported_from) return [];
  if (session.summary.archived) return [{ label: "Unarchive", icon: ArchiveRestore, onSelect: () => actions.onSetArchived(id, false) }];
  return [
    session.summary.pinned
      ? { label: "Unpin", icon: PinOff, onSelect: () => actions.onSetPinned(id, false) }
      : { label: "Pin", icon: Pin, onSelect: () => actions.onSetPinned(id, true) },
    ...(actions.onMove
      ? [{ label: "Move to project…", icon: FolderInput, onSelect: () => actions.onMove?.(id), disabled: persistent, reason: persistent ? "A project's agent stays" : undefined }]
      : []),
    // An environment's agent runs while the daemon does.
    { label: "Archive", icon: Archive, onSelect: () => actions.onSetArchived(id, true), disabled: persistent, reason: persistent ? AGENT_ARCHIVE_REASON : undefined },
  ];
};

/** Sharing: a bundle of a session of the user's own, or a fork of an imported one; importing from any row. */
const sharingItems = (session: SessionState, { onSharing, canImport = true }: SessionRowActions): MenuItem[] => {
  const id = session.summary.session_id;
  if (!onSharing) return [];
  return [
    session.summary.imported_from
      ? { label: "Fork into an environment…", icon: FolderInput, onSelect: () => onSharing(id, "fork") }
      : { label: "Share as bundle…", icon: Download, onSelect: () => onSharing(id, "share") },
    ...(canImport ? [{ label: "Import session…", icon: FolderInput, onSelect: () => onSharing(id, "import") }] : []),
  ];
};

/** The row's ⋯ menu. */
export const menuItems = (
  session: SessionState,
  { persistent }: Named,
  actions: SessionRowActions,
  onRename: () => void,
  agentSettings?: () => void,
): MenuItem[] => {
  const id = session.summary.session_id;
  const { onExport, onDelete } = actions;
  return [
    ...(agentSettings ? [{ label: "Agent settings", icon: Settings, onSelect: agentSettings }] : []),
    { label: "Rename", icon: Pencil, onSelect: onRename, disabled: persistent, reason: persistent ? AGENT_RENAME_REASON : undefined },
    ...filingItems(session, persistent, actions),
    ...(onExport
      ? [
          { label: "Export as Markdown", icon: Download, onSelect: () => onExport(id, "markdown") },
          { label: "Export as JSON", icon: Download, onSelect: () => onExport(id, "json") },
        ]
      : []),
    ...sharingItems(session, actions),
    ...(onDelete ? [{ ...deleteItem(session.summary), icon: Trash, separatorBefore: true, onSelect: () => onDelete(id) }] : []),
  ];
};

/** Escape marks the field so leaving it keeps the old title; Enter and Escape both leave it. */
const onRenameKey = (event: KeyboardEvent<HTMLInputElement>): void => {
  if (event.key === "Escape") {
    event.stopPropagation();
    event.currentTarget.dataset.cancel = "true";
  }
  if (event.key === "Enter" || event.key === "Escape") event.currentTarget.blur();
};

export function SessionRow({
  session,
  depth,
  env,
  selected,
  joined,
  renaming,
  onRenaming,
  titleOf,
  actions,
}: {
  session: SessionState;
  /** How deep a branch sits under the session it came from; 0 for a root. */
  depth: number;
  env: EnvironmentInfo | null;
  selected: boolean;
  /** The row arrived while the list was showing, so it fades in (shared/joined.ts). */
  joined: boolean;
  renaming: boolean;
  onRenaming: (renaming: boolean) => void;
  titleOf: (sessionId: string) => string | null;
  actions: SessionRowActions;
}) {
  const id = session.summary.session_id;
  const named = nameOf(session, env);
  const { title, persistent } = named;
  const agent = persistent ? agentOfSession(env, id) : null;
  const { onAgentSettings } = actions;
  const agentSettings = env && agent && onAgentSettings ? () => onAgentSettings(env.id, agent.id) : undefined;
  // `updatedAt` is a time once the session has had an event here, else only an ordering key.
  const at = session.summary.archived ? session.summary.archived_at : Math.max(session.updatedAt, session.summary.created_at ?? 0);
  // Enter and leaving the field keep the new title; Escape keeps the old one.
  const finishRename = (input: HTMLInputElement) => {
    onRenaming(false);
    const value = input.value.trim();
    if (input.dataset.cancel !== "true" && value !== title) actions.onRename(id, value);
  };
  const classes = [depth > 0 && "branch-row", joined && "joined"].filter(Boolean).join(" ");
  return (
    <li className={classes || undefined} style={depth > 0 ? ({ "--branch-depth": depth } as CSSProperties) : undefined}>
      <div className="row nav-row session-row">
        {renaming ? (
          <input
            className="session-rename"
            aria-label="Session title"
            defaultValue={title}
            autoFocus
            onFocus={(event) => event.currentTarget.select()}
            onKeyDown={onRenameKey}
            onBlur={(event) => finishRename(event.currentTarget)}
          />
        ) : (
          <Tooltip text={hoverText(hoverLines(session, named, at, titleOf))}>
            <button
              className={`row-main nav-row-main session-row-main${selected ? " selected" : ""}`}
              aria-current={selected ? "true" : undefined}
              data-session-row={id}
              onClick={() => actions.onSelect(id)}
              onDoubleClick={() => !persistent && onRenaming(true)}
            >
              <span className={`status-dot ${session.status}`} role="img" aria-label={statusText(session)} />
              <span className="name">{title}</span>
              {!!session.summary.pinned && <Pin className="pin-mark" aria-label="Pinned" />}
              {!!session.summary.open_requests && <span className="session-open">{session.summary.open_requests} open</span>}
              <span className="session-ago">{formatAgo(at)}</span>
            </button>
          </Tooltip>
        )}
        <Menu label={`More for ${title}`} items={menuItems(session, named, actions, () => onRenaming(true), agentSettings)} />
      </div>
    </li>
  );
}

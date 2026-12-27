// The Projects panel on the left: one list where each environment is a collapsible project row with
// its sessions nested under it. An environment is a named set of folders; its sessions' tools may
// use every folder, and the first is the working directory. Environments are created and edited in
// the environment window (EnvironmentWindow.tsx). Sessions that belong to no environment sit under
// "Unsorted". A session row is one line: a status dot, its title, and how long ago it was active,
// with the rest in its tooltip; double-click the title, or use the "more" menu, to rename it. A
// project's row names its folders in its tooltip.
// Pinned environments and sessions come first; archived sessions are kept apart in a collapsed
// Archived group at the bottom. A search box above the list searches what was said and done in them
// (SessionSearch.tsx).

import { Archive, ChevronDown, ChevronRight, FolderInput, FolderOpen, Pencil, Pin, PinOff, Trash } from "lucide-react";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import type { EnvironmentInfo, SessionStatus } from "@imperium/protocol";

import { EmptyState } from "@imperium/ui";
import { Menu } from "../components/Menu";
import { Tooltip } from "../components/Tooltip";
import { environmentById } from "../environments/byId";
import { Select } from "../components/Select";
import { ProjectIcon, environmentIcon, sameFolder } from "../environments/projectIcons";
import { UNSORTED, whyNotHere } from "../sessions/moveSession";
import type { SearchClient } from "../sessions/sessionSearch";
import { useJoined } from "../shared/joined.ts";
import { nestBranches } from "../sessions/branches";
import { sessionTitle, type SessionState } from "@imperium/client";
import { SessionRow, type SessionRowActions } from "./SessionRow";
import type { SharingKind } from "../sessions/sharing";
import { SessionSearch } from "./SessionSearch";

/** The environment a session works in: the one it names, else the one whose first folder it uses. */
export function environmentOf(session: SessionState, environments: EnvironmentInfo[]): EnvironmentInfo | null {
  const id = session.summary.environment_id;
  if (id) return environmentById(environments, id);
  return environments.find((env) => env.folders[0] && sameFolder(env.folders[0], session.summary.project_dir)) ?? null;
}

/** Home first, then pinned environments, otherwise in the daemon's order (creation). */
export function sortEnvironments(environments: EnvironmentInfo[]): EnvironmentInfo[] {
  return environments
    .map((env, index) => ({ env, index }))
    .sort(
      (a, b) =>
        Number(!!b.env.builtin) - Number(!!a.env.builtin) ||
        Number(!!b.env.pinned) - Number(!!a.env.pinned) ||
        a.index - b.index,
    )
    .map(({ env }) => env);
}

/** What an empty list says while the daemon is away: why it is empty and where the next step is. */
export const NOT_CONNECTED_BODY = "Imperium Core is not connected. Reconnect from the bar at the top of the window.";

export type EnvironmentActions = {
  onEdit: (id: string) => void;
  onSetPinned: (env: EnvironmentInfo, pinned: boolean) => void;
  onDelete: (id: string) => void;
};

/** The order of the sessions inside each project. */
export type SessionSort = "recent" | "status";

const SORT_OPTIONS: { value: SessionSort; label: string }[] = [
  { value: "recent", label: "Recent" },
  { value: "status", label: "By status" },
];

/** The sort of the sessions inside each project, shown in the panel header. */
export function SessionSortSelect({ sort, onSort }: { sort: SessionSort; onSort: (sort: SessionSort) => void }) {
  return (
    <Select
      aria-label="Sort sessions"
      className="sessions-sort"
      value={sort}
      onChange={(value) => onSort(value as SessionSort)}
      options={SORT_OPTIONS}
    />
  );
}

/** Statuses, in the order "By status" lists them: waiting for approval first, merged last. */
const STATUS_ORDER: SessionStatus[] = ["needs_attention", "working", "watching", "paused", "idle", "merged"];

/** An environment's persistent agent first, then pinned sessions, then the most recently active. */
export function sortSessions(sessions: SessionState[]): SessionState[] {
  return [...sessions].sort(
    (a, b) =>
      Number(!!b.summary.persistent) - Number(!!a.summary.persistent) ||
      Number(!!b.summary.pinned) - Number(!!a.summary.pinned) ||
      b.updatedAt - a.updatedAt,
  );
}

/** The project a session is listed under. */
export const projectOf = (session: SessionState, environments: EnvironmentInfo[]): string =>
  environmentOf(session, environments)?.id ?? UNSORTED;

type Project = { key: string; env: EnvironmentInfo | null; sessions: SessionState[] };

/** Every environment with its sessions, in list order, then "Unsorted" when something has no environment. */
export function groupByProject(sessions: SessionState[], environments: EnvironmentInfo[], sort: SessionSort): Project[] {
  const rank = (session: SessionState) => (sort === "status" ? STATUS_ORDER.indexOf(session.status) : 0);
  const sorted = sortSessions(sessions).sort((a, b) => rank(a) - rank(b));
  const projects: Project[] = sortEnvironments(environments).map((env) => ({
    key: env.id,
    env,
    sessions: sorted.filter((s) => projectOf(s, environments) === env.id),
  }));
  const unsorted = sorted.filter((s) => projectOf(s, environments) === UNSORTED);
  if (unsorted.length > 0) projects.push({ key: UNSORTED, env: null, sessions: unsorted });
  return projects;
}

/** The archived sessions: a group that stays folded until asked for. */
function ArchivedSessions({ count, children }: { count: number; children: ReactNode }) {
  return (
    <details className="session-group archived-sessions">
      <summary className="session-group-label">
        <Archive aria-hidden="true" />
        <span>Archived</span>
        <span className="session-group-count">{count}</span>
      </summary>
      <ul className="list" aria-label="Archived sessions">
        {children}
      </ul>
    </details>
  );
}

/** What a project row's tooltip says: the environment's folders, one to a line, or why it has none. */
const envHoverText = (env: EnvironmentInfo): ReactNode =>
  env.folders.length
    ? env.folders.map((folder, index) => (
        <span key={index} className="tooltip-line">
          {folder}
        </span>
      ))
    : env.builtin
      ? "Home: no project folders; sessions work in their own scratch folders"
      : "No folders yet";

/** One project: the disclosure for its sessions, the environment's row and menu, and the sessions. */
function ProjectRow({
  project,
  open,
  selected,
  joined,
  connected,
  onOpenChange,
  onSelect,
  actions,
  moveHere,
  children,
}: {
  project: Project;
  open: boolean;
  /** The environment new sessions start in. */
  selected: boolean;
  joined: boolean;
  connected: boolean;
  onOpenChange: (open: boolean) => void;
  onSelect: (environmentId: string) => void;
  actions: EnvironmentActions;
  /** Moves the open session here, or why it cannot be; no such item without it. */
  moveHere?: { why: string | null; onSelect: () => void };
  children: ReactNode;
}) {
  const { env, sessions } = project;
  const listId = useId();
  const name = env?.name ?? "Unsorted";
  const Chevron = open ? ChevronDown : ChevronRight;
  return (
    <li className={joined ? "project joined" : "project"}>
      <div className="row nav-row project-row">
        <button
          type="button"
          className="project-toggle"
          aria-label={`Sessions in ${name}`}
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          onClick={() => onOpenChange(!open)}
        >
          <Chevron aria-hidden="true" />
        </button>
        <Tooltip text={env ? envHoverText(env) : "Sessions that belong to no environment"}>
          <button
            type="button"
            className={`row-main nav-row-main${selected ? " selected" : ""}`}
            aria-current={selected ? "true" : undefined}
            onClick={() => (env ? onSelect(env.id) : onOpenChange(!open))}
            onDoubleClick={() => env && connected && actions.onEdit(env.id)}
          >
            {env && <ProjectIcon choice={environmentIcon(env)} />}
            <span className="name">{name}</span>
            {env?.pinned && <Pin className="pin-mark" aria-label="Pinned" />}
          </button>
        </Tooltip>
        <span className="session-group-count" aria-hidden="true">
          {sessions.length}
        </span>
        {env && (
          <Menu
            label={`More for ${env.name}`}
            items={[
              { label: "Edit", icon: Pencil, onSelect: () => actions.onEdit(env.id), disabled: !connected },
              env.pinned
                ? { label: "Unpin", icon: PinOff, onSelect: () => actions.onSetPinned(env, false), disabled: !connected }
                : { label: "Pin", icon: Pin, onSelect: () => actions.onSetPinned(env, true), disabled: !connected },
              ...(moveHere
                ? [
                    {
                      label: "Move the open session here…",
                      icon: FolderInput,
                      onSelect: moveHere.onSelect,
                      disabled: !connected || moveHere.why !== null,
                      reason: moveHere.why ?? undefined,
                    },
                  ]
                : []),
              ...(env.builtin
                ? []
                : [{ label: "Delete…", icon: Trash, danger: true, onSelect: () => actions.onDelete(env.id), disabled: !connected }]),
            ]}
          />
        )}
      </div>
      {open &&
        (sessions.length > 0 ? (
          <ul id={listId} className="list project-sessions" aria-label={`Sessions in ${name}`}>
            {children}
          </ul>
        ) : (
          <p id={listId} className="project-empty">
            No sessions
          </p>
        ))}
    </li>
  );
}

/** What the Projects panel takes. */
type ProjectsPanelProps = {
  /** Every session; each is listed under its environment. */
  sessions: SessionState[];
  environments: EnvironmentInfo[];
  /** The selected session. */
  selected: string | null;
  /** The environment new sessions start in. */
  selectedEnvironment: string | null;
  /** The order inside each project; the header's `SessionSortSelect` sets it. */
  sort: SessionSort;
  /** The ids of the projects folded shut, `UNSORTED` included. */
  collapsed: string[];
  onProjectOpen: (projectId: string, open: boolean) => void;
  onSelectEnvironment: (environmentId: string) => void;
  environmentActions: EnvironmentActions;
  onSelect: (sessionId: string) => void;
  onSetPinned: (sessionId: string, pinned: boolean) => void;
  /** Archives a session (`true`) or resumes an archived one. */
  onSetArchived: (sessionId: string, archived: boolean) => void;
  /** Asks to move a session: to the project given, or to one the user then chooses; no move items without it. */
  onMove?: (sessionId: string, project: string | null) => void;
  /** Asks to delete a session for good (the app confirms first); no Delete item without it. */
  onDelete?: (sessionId: string) => void;
  /** Renames a session; an empty title lets it be titled automatically again. */
  onRename: (sessionId: string, title: string) => void;
  /** Exports a session's transcript (running or archived) as Markdown or JSON; no export items without it. */
  onExport?: (sessionId: string, format: "markdown" | "json") => void;
  /** Opens the share, import or fork dialog for a session. */
  onSharing?: (sessionId: string, kind: SharingKind) => void;
  canImport?: boolean;
  /** Searches sessions; no search box without one. */
  /** Opens a persistent agent's page; no Agent settings item without it. */
  onAgentSettings?: SessionRowActions["onAgentSettings"];
  client?: SearchClient | null;
  /** Opens a session at a search hit's history event. */
  onOpenHit?: (sessionId: string, eventIndex: number) => void;
  /** Whether the daemon is connected: a new session needs it. */
  connected?: boolean;
  /** Opens the new-session view; the empty state offers it while connected. */
  onNew?: () => void;
  /** Opens the environment window for a new one; the empty state offers it while connected. */
  onNewEnvironment?: () => void;
};

export function ProjectsPanel({
  sessions,
  environments,
  selected,
  selectedEnvironment,
  sort,
  collapsed,
  onProjectOpen,
  onSelectEnvironment,
  environmentActions,
  onSelect,
  onSetPinned,
  onSetArchived,
  onMove,
  onDelete,
  onRename,
  onExport,
  onAgentSettings,
  onSharing,
  canImport,
  client = null,
  onOpenHit,
  connected = true,
  onNew,
  onNewEnvironment,
}: ProjectsPanelProps) {
  const [searchActive, setSearching] = useState(false);
  // The session whose title is being edited in place.
  const [renaming, setRenaming] = useState<string | null>(null);
  // Only a session or environment that arrives while the list is showing fades in (docs/22, Motion).
  const joinedSessions = useJoined(sessions.map((session) => session.summary.session_id));
  const joinedProjects = useJoined(environments.map((env) => env.id));
  // A session selected from elsewhere (search, the palette) opens its project so its row shows. The
  // selection the window opened with does not: a project folded before a restart stays folded.
  const previous = useRef(selected);
  useEffect(() => {
    if (previous.current === selected) return;
    previous.current = selected;
    const session = sessions.find((s) => s.summary.session_id === selected);
    if (session) onProjectOpen(projectOf(session, environments), true);
  }, [selected, sessions, environments, onProjectOpen]);
  // While a query is entered, its results stand in for the list.
  const searching = searchActive && !!client && !!onOpenHit;
  const active = sessions.filter((s) => !s.summary.archived);
  const archived = sortSessions(sessions.filter((s) => s.summary.archived)).sort(
    (a, b) => (b.summary.archived_at ?? 0) - (a.summary.archived_at ?? 0),
  );

  const actions: SessionRowActions = {
    onSelect,
    onSetPinned,
    onSetArchived,
    onMove: onMove && connected ? (id) => onMove(id, null) : undefined,
    onDelete,
    onRename,
    onExport,
    onAgentSettings,
    onSharing,
    canImport,
  };
  const open = sessions.find((session) => session.summary.session_id === selected);
  /** The project row's move item: the open session, when it can come here. */
  const moveHere = (project: string) =>
    onMove && {
      why: whyNotHere(open ? { summary: open.summary, project: projectOf(open, environments) } : null, project),
      onSelect: () => open && onMove(open.summary.session_id, project),
    };
  /** The title of the session a branch came from, for a row's hover text. */
  const titleOf = (sessionId: string): string | null => {
    const source = sessions.find((s) => s.summary.session_id === sessionId);
    return source ? sessionTitle(source) : null;
  };
  const row = ({ session, depth }: { session: SessionState; depth: number }) => {
    const id = session.summary.session_id;
    return (
      <SessionRow
        key={id}
        session={session}
        depth={depth}
        env={environmentOf(session, environments)}
        selected={id === selected}
        joined={joinedSessions.has(id)}
        renaming={renaming === id}
        onRenaming={(on) => setRenaming(on ? id : null)}
        titleOf={titleOf}
        actions={actions}
      />
    );
  };
  const projects = groupByProject(active, environments, sort);

  return (
    <div className="sessions projects">
      {client && onOpenHit && <SessionSearch client={client} onOpen={onOpenHit} onActiveChange={setSearching} />}
      {!searching && projects.length > 0 && (
        <ul className="list project-list" aria-label="Projects">
          {projects.map((project) => (
            <ProjectRow
              key={project.key}
              project={project}
              open={!collapsed.includes(project.key)}
              selected={project.key === selectedEnvironment}
              joined={joinedProjects.has(project.key)}
              connected={connected}
              onOpenChange={(open) => onProjectOpen(project.key, open)}
              onSelect={onSelectEnvironment}
              actions={environmentActions}
              moveHere={moveHere(project.key)}
            >
              {nestBranches(project.sessions).map(row)}
            </ProjectRow>
          ))}
        </ul>
      )}
      {!searching && environments.length === 0 && active.length === 0 ? (
        <EmptyState
          icon={FolderOpen}
          title={connected ? "No environments yet" : "No environments known yet"}
          body={connected ? "An environment is a set of folders the agents work in." : NOT_CONNECTED_BODY}
          action={
            connected && onNewEnvironment ? (
              <button type="button" className="primary" onClick={onNewEnvironment}>
                Create an environment
              </button>
            ) : undefined
          }
        />
      ) : (
        !searching &&
        active.length === 0 && (
          <EmptyState
            title="No sessions yet"
            body={connected ? undefined : NOT_CONNECTED_BODY}
            action={
              connected && onNew ? (
                <button type="button" className="primary" onClick={onNew}>
                  Start a session
                </button>
              ) : undefined
            }
          />
        )
      )}
      {!searching && archived.length > 0 && <ArchivedSessions count={archived.length}>{nestBranches(archived).map(row)}</ArchivedSessions>}
    </div>
  );
}

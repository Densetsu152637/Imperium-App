// The panel on the left by default: the environments as projects, each with its sessions.

import { FolderPlus, Plus } from "lucide-react";

import { IconButton } from "../../components/IconButton";
import type { PanelSpec } from "../../layout/Columns";
import { PROJECTS_PANEL } from "../../layout/removedPanels";
import { ProjectsPanel, SessionSortSelect } from "../../panels/NavigationPanels";
import type { PanelCtx } from "./context";

/** The Projects panel: the list, its sort and the ways to a new environment and a new session. */
export const projectsPanel = ({ state, actions, workspace }: PanelCtx): PanelSpec => {
  const { client, envs, store, overlays, sessionSort, setSessionSort, collapsedProjects, setProjectOpen } = state;
  const { showEnvironment, envActions } = workspace;
  const { newSessionView, selectSession, setSessionPinned, setSessionArchived, renameSession, exportSessionTranscript, openSearchHit } = actions;
  const newEnvironment = () => overlays.setEnvWindow({ id: null });
  return {
    id: PROJECTS_PANEL,
    title: "Projects",
    actions: (
      <>
        <SessionSortSelect sort={sessionSort} onSort={setSessionSort} />
        <IconButton
          icon={FolderPlus}
          size="sm"
          className="panel-tool"
          onClick={newEnvironment}
          disabled={!client}
          label="New environment"
          tooltip={client ? undefined : "New environment: Imperium Core is not connected"}
        />
        <IconButton
          icon={Plus}
          size="sm"
          className="panel-tool"
          onClick={newSessionView}
          disabled={!client}
          label="New session"
          tooltip={client ? "New session: choose its options and write the first message in the middle panel" : "New session: Imperium Core is not connected"}
        />
      </>
    ),
    body: (
      <ProjectsPanel
        sessions={store.allSessions}
        environments={envs.environments}
        selected={store.selected}
        selectedEnvironment={envs.envId}
        sort={sessionSort}
        collapsed={collapsedProjects}
        onProjectOpen={setProjectOpen}
        onSelectEnvironment={(id) => {
          showEnvironment(id);
          store.setSelected(null);
        }}
        environmentActions={envActions}
        onSelect={selectSession}
        onSetPinned={setSessionPinned}
        onSetArchived={setSessionArchived}
        onMove={client && client.daemon?.server !== true ? (sessionId, to) => overlays.setMoving({ client, sessionId, to }) : undefined}
        onDelete={client && client.daemon?.server !== true ? overlays.setDeleting : undefined}
        onRename={renameSession}
        onExport={exportSessionTranscript}
        onAgentSettings={(id, agentId) => overlays.setEnvWindow({ id, agentId })}
        onSharing={client ? (sessionId, kind) => overlays.setSharing({ client, sessionId, kind }) : undefined}
        canImport={client?.daemon?.server !== true}
        client={client}
        onOpenHit={openSearchHit}
        connected={!!client}
        onNew={newSessionView}
        onNewEnvironment={newEnvironment}
      />
    ),
  };
};

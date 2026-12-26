// The environment window's Folders & runtime section.

import { FolderPlus, X } from "lucide-react";
import type { RuntimeTestResult } from "@imperium/protocol";

import { Badge } from "@imperium/ui";
import { IconButton } from "../../components/IconButton";
import { Row } from "../../components/SettingsRow";
import { EnvironmentRuntimeFields, isRemote } from "../../panels/EnvironmentRuntimeFields";
import { Group } from "./Group";
import type { WindowActions } from "./windowActions";
import type { WindowState } from "./windowState";

/** The Folders section: the folders, and the runtime with its worktree settings. */
export function FoldersSection({ w, a }: { w: WindowState; a: WindowActions }) {
  const { environment, client, creating, builtin, runtime, setRuntime, projectWorktrees, setProjectWorktrees, worktreeDir, setWorktreeDir, inheritedWorktreePath, typedFolder, setTypedFolder, runtimeChanged, folders, disabled } = w;
  const { addFolder, removeFolder } = a;
  const remote = isRemote(runtime);
  // The folder picker shows this computer's folders, which are not the server's.
  const typed = remote || client?.daemon?.server === true;
  const runtimeUnsaved = remote && runtimeChanged;
  return (
    <div className="environment-section">
      <Row
        label="Folders"
        description={
          remote
            ? "Paths inside the runtime. The first is the working directory."
            : typed
              ? "Folders on the server that sessions can work in; the first is the working directory. Removing one leaves it on disk."
              : "Sessions can work in these folders; the first is the working directory. Removing one leaves it on disk."
        }
      >
        {!typed && (
          <button type="button" onClick={() => void addFolder()} disabled={disabled}>
            <FolderPlus aria-hidden="true" /> Add folder
          </button>
        )}
      </Row>
      {typed && (
        <Group label="Folder path" hint={remote ? "A path inside the runtime, such as /home/me/project." : "A path on the server, such as /srv/project."}>
          <span className="environment-inline">
            <input
              type="text"
              className="field"
              aria-label="Folder path"
              placeholder={remote ? "/home/me/project" : "/srv/project"}
              value={typedFolder}
              onChange={(event) => setTypedFolder(event.target.value)}
            />
            <button
              type="button"
              disabled={disabled || !typedFolder.trim() || runtimeUnsaved}
              title={runtimeUnsaved ? "Save the runtime first" : remote ? "Add this path inside the runtime" : "Add this path on the server"}
              onClick={() => {
                void addFolder(typedFolder.trim());
                setTypedFolder("");
              }}
            >
              <FolderPlus aria-hidden="true" /> Add path
            </button>
          </span>
        </Group>
      )}
      {folders.length > 0 ? (
        <ul className="environment-list" aria-label="Folders">
          {folders.map((folder, index) => (
            <li key={folder} className="environment-list-row">
              <span className="folder-path" title={folder}>
                {folder}
              </span>
              {index === 0 && <Badge>working directory</Badge>}
              <IconButton
                icon={X}
                size="sm"
                label={`Remove ${folder}`}
                tooltip="Remove folder (the folder itself is untouched)"
                disabled={disabled}
                onClick={() => void removeFolder(folder)}
              />
            </li>
          ))}
        </ul>
      ) : (
        <p className="muted environment-empty">
          {environment?.builtin
            ? "Home has no project folders: its sessions work in their own scratch folders. Add a folder only to open a project to them."
            : "No folders yet. Add one to start sessions here; the first is the working directory."}
        </p>
      )}
      <EnvironmentRuntimeFields
        draft={runtime}
        onChange={setRuntime}
        projectWorktrees={projectWorktrees}
        onProjectWorktrees={setProjectWorktrees}
        worktreeDir={worktreeDir}
        onWorktreeDir={setWorktreeDir}
        inheritedWorktreePath={inheritedWorktreePath}
        disabled={disabled}
        fixedLocal={builtin}
        testBlocked={creating ? "Create the environment first" : runtimeChanged ? "Save the runtime first" : null}
        onTest={() => {
          if (!client || !environment) return Promise.reject(new Error("Imperium Core is not connected."));
          return client.call<RuntimeTestResult>("environments.test_runtime", { id: environment.id });
        }}
      />
    </div>
  );
}

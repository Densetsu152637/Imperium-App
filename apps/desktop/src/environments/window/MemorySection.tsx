// The environment window's Memory & working folder section.

import { FileText, FolderOpen } from "lucide-react";

import { Row, RowNote } from "../../components/SettingsRow";
import { ServerUnavailable } from "../../shared/ServerUnavailable";
import type { WindowActions } from "./windowActions";
import type { WindowState } from "./windowState";

/** The Memory and working folder section. */
export function MemorySection({ w, a }: { w: WindowState; a: WindowActions }) {
  const { working, disabled } = w;
  // The daemon opens them with its own computer's programs, which on a server nobody sees.
  const onServer = w.client?.daemon?.server === true;
  const { openWorking } = a;
  return (
    <div className="environment-section">
      <Row
        label="Memory.md"
        description="Notes for this environment only: agents read it at the start of every session here and can add to it."
      >
        {!onServer && (
          <button type="button" onClick={() => void openWorking("memory")} disabled={disabled}>
            <FileText aria-hidden="true" /> Open Memory.md
          </button>
        )}
      </Row>
      <Row
        label="Working folder"
        description="Each session also gets its own scratch folder below it, deleted when the session is archived."
      >
        {!onServer && (
          <button type="button" onClick={() => void openWorking("folder")} disabled={disabled}>
            <FolderOpen aria-hidden="true" /> Open folder
          </button>
        )}
      </Row>
      {onServer && <ServerUnavailable>These files are on the server, so they cannot be opened on this computer. Their folder is below.</ServerUnavailable>}
      <RowNote>
        <code className="path working-folder-path" title={working?.dir}>
          {working?.dir ?? "…"}
        </code>
        {working && (
          <span className="muted">
            {working.memory_exists ? "Memory.md exists" : "No Memory.md yet"}; {working.session_folders} session{" "}
            {working.session_folders === 1 ? "folder" : "folders"}. Move all working folders in Settings → Data and
            storage.
          </span>
        )}
      </RowNote>
    </div>
  );
}

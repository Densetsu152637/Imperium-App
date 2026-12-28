// The environment window's sections: the open one is drawn, the Agents pane stays mounted (hidden)
// so switching away keeps an open agent form.

import { useConfirm } from "@imperium/ui";

import { DraftContext } from "./drafts";
import { EnvironmentAgents } from "../../panels/EnvironmentAgents";
import { EnvironmentConfigSection } from "../../panels/EnvironmentConfigSection";
import { paneHidden, type EnvironmentSectionId } from "../environmentSections";
import { DangerSection } from "./DangerSection";
import { FoldersSection } from "./FoldersSection";
import { GeneralSection } from "./GeneralSection";
import { MemorySection } from "./MemorySection";
import { PermissionsSection } from "./PermissionsSection";
import { SessionsSection } from "./SessionsSection";
import { openSession, openSettings, type WindowActions } from "./windowActions";
import type { WindowProps, WindowState } from "./windowState";

/** The pane of the section that is open (`current`). */
export function WindowSections({ w, a, props, current }: { w: WindowState; a: WindowActions; props: WindowProps; current: { id: EnvironmentSectionId } }) {
  const { environment, client, builtin, busy, agentsRef, setAgentForm } = w;
  const [confirmDialog, confirm] = useConfirm();
  return (
    <>
      {confirmDialog}

      {current.id === "general" && <GeneralSection w={w} a={a} />}

      {current.id === "folders" && <FoldersSection w={w} a={a} />}

      {current.id === "sessions" && (
        <SessionsSection w={w} onOpenSettings={props.onOpenSettings && (() => openSettings(w, props, confirm))} />
      )}

      {/* Always mounted, hidden from other sections: switching away keeps an open agent form. */}
      <div className="environment-section" hidden={paneHidden(current.id, "agents")}>
        <DraftContext.Provider value={w.reportDraft}>
        <EnvironmentAgents
          ref={agentsRef}
          initialAgent={props.agentId}
          sessionOf={props.sessionOf}
          environment={environment}
          client={client}
          disabled={busy}
          onDraftChange={setAgentForm}
          onOpenSession={(sessionId) => openSession(w, props, confirm, sessionId)}
        />
        </DraftContext.Provider>
      </div>

      {current.id === "memory" && environment && <MemorySection w={w} a={a} />}

      {current.id === "config" && environment && (
        <div className="environment-section">
          <EnvironmentConfigSection environment={environment} client={client} />
        </div>
      )}

      {current.id === "permissions" && <PermissionsSection w={w} />}

      {current.id === "danger" && environment && !builtin && <DangerSection w={w} a={a} environment={environment} />}
    </>
  );
}

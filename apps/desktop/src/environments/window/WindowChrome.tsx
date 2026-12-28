// The environment window's frame: the section list, the Cancel and Save footer, and the notices.

import { Bot, FileText, Folder, MessagesSquare, ShieldCheck, SlidersHorizontal, TriangleAlert, type LucideIcon } from "lucide-react";

import { Notice } from "@imperium/ui";
import { DialogNavGroup, DialogNavItem } from "../../components/Dialog";
import { footerSaveBlocked, type EnvironmentSectionId, type sectionsFor } from "../environmentSections";
import type { WindowState } from "./windowState";

const SECTION_ICONS: Record<EnvironmentSectionId, LucideIcon> = {
  general: SlidersHorizontal,
  folders: Folder,
  sessions: MessagesSquare,
  agents: Bot,
  memory: FileText,
  config: FileText,
  permissions: ShieldCheck,
  danger: TriangleAlert,
};

/** The sections of the window, the open one marked. */
export function WindowNav({ w, sections, current, unread = 0 }: { w: WindowState; sections: ReturnType<typeof sectionsFor>; current: { id: EnvironmentSectionId }; unread?: number }) {
  const { environment, setSection } = w;
  return (
    <DialogNavGroup label={environment ? environment.name : "New environment"}>
      {sections.map((entry) => (
        <DialogNavItem
          key={entry.id}
          icon={SECTION_ICONS[entry.id]}
          active={entry.id === current.id}
          onClick={() => setSection(entry.id)}
        >
          {entry.label}
          {entry.id === "agents" && unread > 0 && ` (${unread} unread)`}
        </DialogNavItem>
      ))}
    </DialogNavGroup>
  );
}

/** Cancel, and Create or Save (held back while an agent form holds changes). */
export function WindowFooter({ w, onCancel, onSave }: { w: WindowState; onCancel: () => void; onSave: () => void }) {
  const { busy, client, name, agentForm, creating } = w;
  const blocked = busy
    ? "Working…"
    : !client
      ? "Not connected to Imperium Core."
      : !name.trim()
        ? "Give the environment a name."
        : footerSaveBlocked(agentForm.dirty)
          ? "Save or cancel the agent you are editing first (Agents section)."
          : footerSaveBlocked(Object.values(w.drafts).some(Boolean))
            ? "Save or clear the note or scheduled work you are writing first (Agents section)."
            : null;
  return (
    <>
      {blocked && <span className="muted">{blocked}</span>}
      <button type="button" onClick={onCancel}>
        Cancel
      </button>
      <button type="button" className="primary" onClick={onSave} disabled={blocked !== null}>
        {creating ? "Create" : "Save"}
      </button>
    </>
  );
}

/** The error, and the question asked before unsaved edits are discarded; nothing when neither shows. */
export function WindowNotices({ w, onDiscard }: { w: WindowState; onDiscard: () => void }) {
  const { error, discarding, setDiscarding } = w;
  if (!error && !discarding) return undefined;
  return (
    <div className="environment-notices">
      {error && <Notice tone="danger">{error}</Notice>}
      {discarding && (
        <div role="alertdialog" aria-label="Discard changes?">
          <Notice
            tone="warn"
            title="Discard changes?"
            action={
              <span className="environment-notice-actions">
                <button type="button" onClick={() => setDiscarding(false)} autoFocus>
                  Keep editing
                </button>
                <button type="button" className="danger" onClick={onDiscard}>
                  Discard
                </button>
              </span>
            }
          >
            Unsaved edits to this environment will be lost.
          </Notice>
        </div>
      )}
    </div>
  );
}

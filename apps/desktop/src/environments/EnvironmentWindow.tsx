// The environment window: create an environment, or edit one. It is the shared modal (Settings,
// Connectors, the model editor): sections on the left (General, Folders & runtime, Agents, Memory &
// working folder, Configuration file, Permissions, Danger zone), the selected one on the right, and
// Cancel / Save under it; Esc or a click on the backdrop closes it. A new environment has no
// working folder, configuration file or delete, so those sections are left out, and Home (the
// built-in environment) has no Danger zone and a fixed runtime. Folder changes and agents of an
// existing environment apply at once (each is its own daemon call); everything else (name, icon,
// colour, pet, runtime, project worktrees, permissions) applies with Save. A new environment is
// created with everything at once, its folders included. For a remote runtime, folders are paths
// typed in, inside it. The Pet picks the default pet for the nursery. The Permissions section
// edits path grants and allow / ask / deny rules on top of the global ones. The Configuration
// file section reports what the environment's own `.imperium/config.toml` changes and what it
// asked for that was refused.

import { Dialog } from "../components/Dialog";
import { paneHidden, sectionsFor } from "./environmentSections";
import { WindowFooter, WindowNav, WindowNotices } from "./window/WindowChrome";
import { useAgentNotices } from "./window/useAgentNotices";
import { WindowSections } from "./window/WindowSections";
import { windowActions } from "./window/windowActions";
import { useWindowLoads, useWindowState, type WindowProps } from "./window/windowState";

/** The window that creates an environment or edits one. */
export function EnvironmentWindow(props: WindowProps) {
  const { environment, onClose } = props;
  const w = useWindowState(props);
  useWindowLoads(w);
  const a = windowActions(w, props);

  const title = environment ? `Edit ${environment.name}` : "New environment";
  const sections = sectionsFor({ creating: w.creating, builtin: w.builtin });
  const current = sections.find((entry) => entry.id === w.section) ?? sections[0];
  const unread = useAgentNotices(props.client, environment?.id ?? null, !paneHidden(current.id, "agents"));

  return (
    <Dialog
      label={title}
      title={current.label}
      nav={<WindowNav w={w} sections={sections} current={current} unread={unread} />}
      footer={<WindowFooter w={w} onCancel={() => a.requestClose()} onSave={a.saveEnvironment} />}
      notice={WindowNotices({ w, onDiscard: onClose })}
      onClose={() => a.requestClose()}
      onKeyDown={(event) => {
        // Esc is handled here (preventDefault stops the modal's own close): a held key's repeats
        // are ignored, and while the discard question shows, Esc dismisses it.
        if (event.key === "Escape") {
          event.preventDefault();
          if (!event.repeat) a.requestClose(true);
          return;
        }
        // Ctrl+S (Cmd+S on macOS) saves, like the model editor.
        if ((event.ctrlKey || event.metaKey) && !event.shiftKey && event.key.toLowerCase() === "s") {
          event.preventDefault();
          a.saveNow();
        }
      }}
    >
      <WindowSections w={w} a={a} props={props} current={current} />
    </Dialog>
  );
}

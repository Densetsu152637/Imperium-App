// The built-in panels the user can close and reopen, by id and title (Settings → Panels, the command palette).

/** A built-in panel as Settings → Panels and the command palette list it. */
export type PanelEntry = { id: string; title: string };

/** Panels the user can close and reopen from Settings → Panels. */
export const PANELS: PanelEntry[] = [
  { id: "project-list", title: "Projects" },
  { id: "approvals", title: "Approvals" },
  { id: "agents", title: "Agents" },
  { id: "review", title: "Review" },
  { id: "models", title: "Models" },
  { id: "telemetry", title: "Telemetry" },
  { id: "resources", title: "Resources" },
  { id: "usage", title: "Usage" },
  { id: "worktrees", title: "Worktrees" },
  { id: "schedules", title: "Schedules" },
  { id: "preview", title: "Preview" },
  { id: "browser", title: "Browser" },
  { id: "files", title: "Files" },
  { id: "terminal", title: "Terminal" },
];

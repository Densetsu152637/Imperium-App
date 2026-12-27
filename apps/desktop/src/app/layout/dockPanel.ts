// Docking a detached panel from the main window.

/**
 * Asks the panel's window to close and forgets it only when there is no such window. A live one
 * may hold unsaved text and ask first: it reports `dock` itself once that is settled, and keeps
 * its place in the layout when the user cancels.
 */
export async function dockPanel(id: string, askToClose: (id: string) => void, hasWindow: () => Promise<boolean>, forget: (id: string) => void): Promise<void> {
  askToClose(id);
  if (!(await hasWindow().catch(() => false))) forget(id);
}

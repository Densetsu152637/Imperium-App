// Settings → Worktrees.

import { WorktreeLocationNotice } from "../WorktreeLocationNotice";
import { configGate, useSettingsPage } from "./context";

export function WorktreesPage({ id }: { id: string }) {
  const context = useSettingsPage();
  return (
    configGate(context) ?? (
      <>
        <WorktreeLocationNotice client={context.client!} onMoved={context.reloadConfig} />
        {context.groupedRows(id)}
      </>
    )
  );
}

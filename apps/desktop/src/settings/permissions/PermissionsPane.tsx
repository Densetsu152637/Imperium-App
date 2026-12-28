// Settings → Permissions: the Rules and Auto mode tabs. Both stay mounted, so an unsaved draft
// survives a change of tab.

import { useState, type ReactNode } from "react";
import type { DaemonClient } from "@imperium/client";

import { PermissionsSection } from "../PermissionsSection";
import { RecentlyBlocked } from "./RecentlyBlocked";
import { UserRulesSection } from "./ScopedRulesSection";

const TABS = [
  { id: "rules", label: "Rules" },
  { id: "auto", label: "Auto mode" },
] as const;

export function PermissionsPane({
  client,
  saveOn,
  ruleRows,
  autoRows,
}: {
  client: DaemonClient;
  saveOn: DaemonClient | null;
  /** The daemon settings of each tab. */
  ruleRows: ReactNode;
  autoRows: ReactNode;
}) {
  const [tab, setTab] = useState<(typeof TABS)[number]["id"]>("rules");
  return (
    <>
      <div className="permissions-tabs" role="tablist" aria-label="Permissions">
        {TABS.map(({ id, label }) => (
          <button key={id} role="tab" aria-selected={tab === id} onClick={() => setTab(id)}>
            {label}
          </button>
        ))}
      </div>
      <div role="tabpanel" hidden={tab !== "rules"}>
        <UserRulesSection client={client} saveOn={saveOn} />
        <PermissionsSection client={client} saveOn={saveOn} />
        {ruleRows}
      </div>
      <div role="tabpanel" hidden={tab !== "auto"}>
        {autoRows}
        <p>
          Your own allow, soft deny, hard deny and environment lines for Auto mode are the <code>permissions.auto.allow</code>,{" "}
          <code>soft_deny</code>, <code>hard_deny</code> and <code>environment</code> lists in your configuration file; write{" "}
          <code>$defaults</code> in a list to keep the built-in lines.
        </p>
        {tab === "auto" && <RecentlyBlocked client={client} saveOn={saveOn} />}
      </div>
    </>
  );
}

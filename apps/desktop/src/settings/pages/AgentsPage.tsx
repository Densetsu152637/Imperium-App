// Agents and workflow, and Permissions and Budgets (draft panes).

import { EmptyState } from "@imperium/ui";
import { BudgetsSection } from "../../components/BudgetsEditor";
import { CasCard } from "../CasCard";
import { EscalationCard } from "../EscalationCard";
import { PackUpdates } from "../PackUpdates";
import { PermissionsPane } from "../permissions/PermissionsPane";
import { configGate, useSettingsPage } from "./context";

export function AgentsPage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const { client, config, groupedRows, needsRestart, reloadConfig } = context;
  const cas = config!.entries.find((entry) => entry.key === "tools.cas.enabled");
  return (
    <>
      <EscalationCard
        client={client!}
        profile={String(config!.entries.find((entry) => entry.key === "escalation.profile")?.value ?? "")}
        onWritten={(restart) => {
          if (restart) needsRestart();
          reloadConfig();
        }}
      />
      {groupedRows(id)}
      <CasCard client={client!} setting={JSON.stringify(cas?.value)} />
    </>
  );
}

export function WorkflowPage({ id }: { id: string }) {
  const context = useSettingsPage();
  return (
    configGate(context) ?? (
      <>
        {context.groupedRows(id)}
        <PackUpdates client={context.client!} />
      </>
    )
  );
}

export function PermissionsPage() {
  const { paneClient, saveClient, config, groupedRows } = useSettingsPage();
  if (!paneClient) return <EmptyState title="Connect to imperium-core to change permissions." />;
  return (
    <PermissionsPane
      client={paneClient}
      saveOn={saveClient}
      ruleRows={config && groupedRows("permissions", (key) => !key.startsWith("permissions.auto."))}
      autoRows={config && groupedRows("permissions", (key) => key.startsWith("permissions.auto."))}
    />
  );
}

export function BudgetsPage() {
  const { paneClient, saveClient, paneRows } = useSettingsPage();
  if (!paneClient) return <EmptyState title="Connect to imperium-core to manage budgets." />;
  return (
    <>
      <BudgetsSection client={paneClient} saveOn={saveClient} />
      {paneRows("budgets")}
    </>
  );
}

// Settings → Web and search.

import { BrowserSitesCard } from "../BrowserSitesCard";
import { LocalSearchCard } from "../LocalSearchCard";
import { configGate, useSettingsPage } from "./context";

export function WebPage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const client = context.client!;
  // The card is read again when a setting it shows changes.
  const search = context.config!.entries.filter((entry) => /^web\.(search|search_fallback|local\..+)$/.test(entry.key));
  return (
    <>
      <LocalSearchCard client={client} settings={JSON.stringify(search.map((entry) => entry.value))} />
      {context.groupedRows(id)}
      <BrowserSitesCard client={client} />
    </>
  );
}

// The sections of llama.cpp, vLLM and Princeps: each runtime's daemon settings.

import { Notice } from "@imperium/ui";
import { RUNTIMES } from "../runtimesPresent";
import { configGate, useSettingsPage } from "./context";

export function RuntimePage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const runtime = RUNTIMES.find((each) => each.pane === id);
  const missing = context.installedRuntimes !== null && !context.installedRuntimes.has(id);
  return (
    <>
      {missing && <Notice tone="info">{runtime?.label} is not installed.</Notice>}
      {context.groupedRows(id)}
    </>
  );
}

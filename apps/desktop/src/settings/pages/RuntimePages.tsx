// The sections of llama.cpp, vLLM and Princeps: each starts with the runtime's status card (the one
// the Local models page draws), then its daemon settings under Loading, Memory and Advanced.

import { Notice } from "@imperium/ui";
import { RuntimeCard } from "../../models/local/RuntimeCard";
import { PrincepsRuntimeCard } from "../../models/local/PrincepsCard";
import { VllmCard } from "../../models/local/VllmCard";
import { RUNTIMES, runtimeGroups, runtimesChanged, TUNED_PROFILES } from "../runtimesPresent";
import { ServerReadOnly } from "../ServerReadOnly";
import { paneEntries } from "../sections";
import { serverRefusesSetting } from "../userOnlySettings";
import { configGate, useSettingsPage } from "./context";

export function RuntimePage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const { client, config, onServer, installedRuntimes, configRows, props } = context;
  const runtime = RUNTIMES.find((each) => each.pane === id);
  const missing = installedRuntimes !== null && !installedRuntimes.has(id);
  const entries = paneEntries(config!.entries, id);
  if (id === "config:llamacpp") entries.push(...config!.entries.filter((entry) => entry.key === TUNED_PROFILES));
  const changed = () => {
    runtimesChanged();
    props.onModelsChanged?.();
  };
  const path = config!.entries.find((entry) => entry.key === "runtime.cursus.custom_path")?.value;
  return (
    <>
      {missing && <Notice tone="info">{runtime?.label} is not installed.</Notice>}
      {id === "config:llamacpp" && <RuntimeCard client={client!} onChanged={changed} />}
      {id === "config:vllm" && <VllmCard client={client!} onChanged={changed} />}
      {id === "config:cursus" && <PrincepsRuntimeCard client={client!} serverPath={typeof path === "string" ? path : ""} onChanged={changed} />}
      {onServer && entries.some((entry) => serverRefusesSetting(entry.key)) && <ServerReadOnly />}
      {runtimeGroups(entries).map((group) => (
        <section key={group.heading} className="settings-section" aria-label={group.heading}>
          <h3 className="settings-subhead">{group.heading}</h3>
          {configRows(group.entries)}
        </section>
      ))}
    </>
  );
}

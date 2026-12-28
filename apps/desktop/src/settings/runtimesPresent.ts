// Which local runtimes are installed here, so Settings shows a section only for those (and for a
// runtime the user has set a key of). Each answer comes from the daemon's own status call; a
// daemon that lacks the method, or cannot answer, counts as not installed.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { ModelHouseStatus, RuntimeStatusResult, RuntimeVllmResult } from "@imperium/protocol";

export type Runtime = { pane: string; label: string; prefix: string };

export const RUNTIMES: readonly Runtime[] = [
  { pane: "config:llamacpp", label: "llama.cpp", prefix: "runtime.llamacpp." },
  { pane: "config:vllm", label: "vLLM", prefix: "runtime.vllm." },
  { pane: "config:cursus", label: "Princeps", prefix: "runtime.cursus." },
];

/** The panes of the installed runtimes; null while the daemon has not answered. */
export type Installed = ReadonlySet<string> | null;

export function installedPanes(llamacpp: Pick<RuntimeStatusResult, "installed"> | null, vllm: Pick<RuntimeVllmResult, "managed"> | null, princeps: Pick<ModelHouseStatus, "installed"> | null): Set<string> {
  const panes = new Set<string>();
  if (llamacpp?.installed) panes.add("config:llamacpp");
  if (vllm?.managed?.present) panes.add("config:vllm");
  if (princeps?.installed) panes.add("config:cursus");
  return panes;
}

/** Whether the user, a project file or the environment set one of the runtime's keys. */
export function setByUser(entries: readonly { key: string; source: string }[], runtime: Runtime): boolean {
  return entries.some((entry) => entry.key.startsWith(runtime.prefix) && entry.source !== "default");
}

/** Whether the runtime's section is in the sidebar. */
export function runtimeShown(runtime: Runtime, installed: Installed, entries: readonly { key: string; source: string }[]): boolean {
  return installed?.has(runtime.pane) === true || setByUser(entries, runtime);
}

export function useInstalledRuntimes(client: DaemonClient | null): Installed {
  const [installed, setInstalled] = useState<Installed>(null);
  useEffect(() => {
    if (!client) return;
    let current = true;
    const ask = <T,>(method: string): Promise<T | null> =>
      Promise.resolve()
        .then(() => client.call<T>(method, {}))
        .catch(() => null);
    void Promise.all([ask<RuntimeStatusResult>("runtime.status"), ask<RuntimeVllmResult>("runtime.vllm_status"), ask<ModelHouseStatus>("models.house")]).then(
      ([llamacpp, vllm, princeps]) => {
        if (current) setInstalled(installedPanes(llamacpp, vllm, princeps));
      },
    );
    return () => {
      current = false;
    };
  }, [client]);
  return installed;
}

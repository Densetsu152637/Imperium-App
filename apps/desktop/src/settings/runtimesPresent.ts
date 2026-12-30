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

/** The sub-headings of a runtime's settings, in order; a key none of the first two names is Advanced. */
export const RUNTIME_HEADINGS = ["Loading", "Memory", "Advanced"] as const;

const LOADING = new Set([
  "runtime.llamacpp.backend",
  "runtime.llamacpp.custom_path",
  "runtime.llamacpp.find_existing",
  "runtime.llamacpp.auto_install",
  "runtime.llamacpp.update_external",
  "runtime.llamacpp.check_updates",
  "runtime.llamacpp.prefer_user_build",
  "models.local.tuned_profiles",
  "runtime.vllm.command",
  "runtime.vllm.version",
  "runtime.vllm.docker_image",
  "runtime.vllm.wsl_distro",
  "runtime.cursus.custom_path",
  "runtime.cursus.device",
  "runtime.cursus.update",
]);

const MEMORY = new Set([
  "runtime.llamacpp.context",
  "runtime.llamacpp.initial_pool",
  "runtime.llamacpp.parallel",
  "runtime.llamacpp.cache_type",
  "runtime.llamacpp.idle_unload_s",
  "runtime.llamacpp.gpu_rebalance",
  "runtime.llamacpp.ram_headroom_mb",
  "runtime.vllm.max_gpu_memory_utilization",
  "runtime.cursus.context",
  "runtime.cursus.quant",
]);

/** A key that is about llama.cpp but sits outside `runtime.llamacpp.*`: its section edits it. */
export const TUNED_PROFILES = "models.local.tuned_profiles";

/** A runtime's settings under Loading, Memory and Advanced, without the empty headings. */
export function runtimeGroups<E extends { key: string }>(entries: readonly E[]): { heading: (typeof RUNTIME_HEADINGS)[number]; entries: E[] }[] {
  const headingOf = (key: string) => (LOADING.has(key) ? "Loading" : MEMORY.has(key) ? "Memory" : "Advanced");
  return RUNTIME_HEADINGS.map((heading) => ({ heading, entries: entries.filter((entry) => headingOf(entry.key) === heading) })).filter((group) => group.entries.length > 0);
}

const listeners = new Set<() => void>();

/** A card installed, removed or replaced a runtime: ask again which are installed. */
export function runtimesChanged(): void {
  for (const listener of listeners) listener();
}

/** The daemon's reports of an install or update; one that is no longer running changed something. */
const PROGRESS = new Set(["runtime.install_progress", "runtime.update_progress", "runtime.vllm_progress"]);

/**
 * Asks which runtimes are installed, and again after every install, update or removal, so a
 * section appears and goes without a restart. The house model's download sends no notification, so
 * `models.house` is polled while it reports installing. Returns what stops the watching.
 */
export function watchRuntimes(client: Pick<DaemonClient, "call" | "onNotification">, onInstalled: (installed: Set<string>) => void): () => void {
  let current = true;
  let asked = 0;
  const ask = <T,>(method: string): Promise<T | null> =>
    Promise.resolve()
      .then(() => client.call<T>(method, {}))
      .catch(() => null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const follow = (turn: number) => {
    timer = setTimeout(() => {
      void ask<ModelHouseStatus>("models.house").then((princeps) => {
        if (!current || turn !== asked) return;
        if (princeps?.installing) follow(turn);
        else read();
      });
    }, 2000);
  };
  const read = () => {
    const turn = ++asked;
    clearTimeout(timer);
    void Promise.all([ask<RuntimeStatusResult>("runtime.status"), ask<RuntimeVllmResult>("runtime.vllm_status"), ask<ModelHouseStatus>("models.house")]).then(
      ([llamacpp, vllm, princeps]) => {
        // A later question's answer wins over an earlier one that arrives after it.
        if (!current || turn !== asked) return;
        onInstalled(installedPanes(llamacpp, vllm, princeps));
        if (princeps?.installing) follow(turn);
      },
    );
  };
  const off = client.onNotification((notification) => {
    if (PROGRESS.has(notification.method) && (notification.params as { state?: string }).state !== "running") read();
  });
  listeners.add(read);
  read();
  return () => {
    current = false;
    clearTimeout(timer);
    listeners.delete(read);
    off();
  };
}

export function useInstalledRuntimes(client: DaemonClient | null): Installed {
  const [installed, setInstalled] = useState<Installed>(null);
  useEffect(() => {
    if (!client) return;
    return watchRuntimes(client, setInstalled);
  }, [client]);
  return installed;
}

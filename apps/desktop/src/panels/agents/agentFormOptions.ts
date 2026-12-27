// What the agent form reads from the daemon: the installed MCP servers and plugins, the global
// settings in force and the environment's missing folders. Each is null when it cannot be read,
// and the form still saves.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { ConfigDescribeResult, McpListResult } from "@imperium/protocol";

import type { GlobalRunSettings } from "./AgentFields.tsx";

export type AgentFormOptions = {
  mcp: string[] | null;
  plugins: string[] | null;
  global: GlobalRunSettings;
  missingFolders: string[] | null;
};

const UNKNOWN: AgentFormOptions = { mcp: null, plugins: null, global: { mode: null, effort: null, expiry: null }, missingFolders: null };

export function useAgentFormOptions(client: DaemonClient | null, environmentId: string): AgentFormOptions {
  const [options, setOptions] = useState(UNKNOWN);
  useEffect(() => {
    setOptions(UNKNOWN);
    if (!client) return;
    let live = true;
    const set = (part: Partial<AgentFormOptions>) => live && setOptions((all) => ({ ...all, ...part }));
    client.call<McpListResult>("mcp.list").then(
      (listed) => set({ mcp: listed.servers.map((server) => server.name), plugins: listed.plugins.map((plugin) => plugin.name) }),
      () => {},
    );
    client.call<ConfigDescribeResult>("config.describe", {}).then(
      ({ entries }) => {
        const value = (key: string) => entries.find((entry) => entry.key === key)?.value;
        const text = (key: string) => (typeof value(key) === "string" ? (value(key) as string) : null);
        const expiry = value("initiative.request_expiry_min");
        set({ global: { mode: text("permissions.mode"), effort: text("models.effort"), expiry: typeof expiry === "number" ? expiry : null } });
      },
      () => {},
    );
    // `missing_folders` is an addition to the list; a daemon that cannot tell leaves it out.
    client.call<{ missing_folders?: string[] }>("environments.agent_list", { environment_id: environmentId }).then(
      (listed) => set({ missingFolders: listed.missing_folders ?? null }),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [client, environmentId]);
  return options;
}

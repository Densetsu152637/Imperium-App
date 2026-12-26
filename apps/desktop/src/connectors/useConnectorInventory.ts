import { useCallback, useEffect, useState } from "react";
import type { ConfigSetResult, McpCatalogResult, McpListResult, McpLoginResult, McpLogoutResult, McpRemoveResult, McpSaveResult, McpServerInfo, McpStatus, PluginInfo } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { isAttachedDaemon, readConnectorInventory, userCaller, type Caller } from "../daemon/userCall";
import { openExternal } from "../shared/openExternal";
import { message } from "./common";
import { inventoryRequests, testConnector } from "./inventory";

export function useConnectorInventory(client: DaemonClient | null) {
  const [inventory, setInventory] = useState<{ client: DaemonClient; value: McpListResult } | null>(null);
  const [requests] = useState(inventoryRequests);
  const installed = inventory && inventory.client === client ? inventory.value : null;
  const setInstalled = (update: (current: McpListResult | null) => McpListResult | null) =>
    setInventory((current) => {
      if (!current || current.client !== client) return current;
      const value = update(current.value);
      return value ? { client: current.client, value } : null;
    });
  const [catalog, setCatalog] = useState<McpCatalogResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (!client) return;
    await requests.refresh(
      () => readConnectorInventory(client),
      (value) => setInventory({ client, value }),
      (failure) => setError(message(failure)),
    );
  }, [client, requests]);

  useEffect(() => {
    if (!client) return;
    let active = true;
    void refresh();
    client.call<McpCatalogResult>("mcp.catalog").then(
      (value) => { if (active) setCatalog(value); },
      (failure: unknown) => { if (active) setError(message(failure)); },
    );
    return () => {
      active = false;
      requests.retire();
    };
  }, [client, refresh, requests]);

  // While a sign-in waits for the browser, look again every couple of seconds.
  const signingIn = installed?.servers.some((s) => s.status.sign_in === "signing_in") ?? false;
  useEffect(() => {
    if (!signingIn) return;
    const timer = window.setInterval(() => void refresh(), 2000);
    return () => window.clearInterval(timer);
  }, [signingIn, refresh]);

  return { installed, setInstalled, catalog, error, setError, refresh, activeSelection: requests.activeSelection };
}

type Inventory = ReturnType<typeof useConnectorInventory>;
export function useConnectorActions(
  client: DaemonClient | null,
  caller: Caller,
  { installed, refresh, setError, setInstalled }: Inventory,
) {
  const [restartNeeded, setRestartNeeded] = useState(false);
  // The address of a sign-in under way, kept on screen so it can be reopened or copied.
  const [signInAddress, setSignInAddress] = useState<{ name: string; url: string } | null>(null);

  const replaceServer = (server: McpServerInfo) =>
    setInstalled((current) =>
      current && {
        ...current,
        servers: [...current.servers.filter((s) => s.name !== server.name), server].sort((a, b) => a.name.localeCompare(b.name)),
      },
    );

  /** Starts an OAuth sign-in and opens the address in the user's own browser. */
  const signIn = async (name: string) => {
    if (!client) return;
    try {
      const { authorization_url } = await userCaller.call<McpLoginResult>("mcp.login", { name });
      if (!isAttachedDaemon(client)) return;
      setSignInAddress({ name, url: authorization_url });
      await refresh();
      await openExternal(authorization_url);
    } catch (failure) {
      setError(message(failure));
    }
  };

  const signOut = async (name: string) => {
    if (!client) return;
    try {
      await userCaller.call<McpLogoutResult>("mcp.logout", { name });
      setSignInAddress((current) => (current?.name === name ? null : current));
      await refresh();
    } catch (failure) {
      setError(message(failure));
    }
  };

  const setEnabled = async (name: string, enabled: boolean) => {
    if (!client) return;
    try {
      replaceServer((await caller.call<McpSaveResult>("mcp.set_enabled", { name, enabled })).server);
    } catch (failure) {
      setError(message(failure));
    }
  };

  const remove = async (name: string, forgetSecrets: boolean) => {
    if (!client) return;
    try {
      await caller.call<McpRemoveResult>("mcp.remove", { name, forget_secrets: forgetSecrets });
      setInstalled((current) => current && { ...current, servers: current.servers.filter((s) => s.name !== name) });
    } catch (failure) {
      setError(message(failure));
    }
  };

  const setPluginEnabled = async (plugin: PluginInfo, enabled: boolean) => {
    if (!client || !installed) return;
    const disabled = installed.plugins.filter((p) => (p.name === plugin.name ? !enabled : !p.enabled)).map((p) => p.name);
    try {
      const result = await caller.call<ConfigSetResult>("config.set", {
        key: "extensions.disabled_plugins",
        value: disabled.length > 0 ? disabled : null,
      });
      if (result.restart) setRestartNeeded(true);
      setInstalled(
        (current) =>
          current && { ...current, plugins: current.plugins.map((p) => (p.name === plugin.name ? { ...p, enabled } : p)) },
      );
    } catch (failure) {
      setError(message(failure));
    }
  };

  return {
    replaceServer, signIn, signOut, signInAddress,
    setSignInAddress, setEnabled, remove, setPluginEnabled, restartNeeded,
  };
}


type TestResult = { name: string; status: McpStatus };

/** A manual result is displayed on its own. The row remains a view of the current listing. */
export function useConnectorTest(
  client: DaemonClient | null,
  caller: Caller,
  { setError, refresh, activeSelection }: Inventory,
) {
  const [pending, setPending] = useState<{ client: DaemonClient; current: () => boolean; names: Set<string> } | null>(null);
  const [output, setOutput] = useState<{ client: DaemonClient; current: () => boolean; result: TestResult } | null>(null);
  const testing = pending?.client === client && pending.current() ? pending.names : new Set<string>();
  const result = output?.client === client && output.current() ? output.result : null;

  const test = async (name: string) => {
    if (!client || !isAttachedDaemon(client)) return;
    const current = activeSelection();
    setOutput(null);
    setPending((previous) => ({
      client,
      current,
      names: new Set(previous?.client === client && previous.current() ? previous.names : []).add(name),
    }));
    try {
      await testConnector(caller, name, current, (status) => setOutput({ client, current, result: { name, status } }), refresh);
    } catch (failure) {
      if (current()) setError(message(failure));
    } finally {
      if (current()) setPending((previous) => {
        if (previous?.client !== client) return previous;
        const names = new Set(previous.names);
        names.delete(name);
        return { client, current, names };
      });
    }
  };

  return { test, testing, result, dismiss: () => setOutput(null) };
}

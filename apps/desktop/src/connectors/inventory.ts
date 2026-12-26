import type { McpListResult, McpStatus } from "@imperium/protocol";

/** A caller bound to the selected daemon, as opposed to the native bridge's local endpoint. */
export type InventoryPeer = {
  call<Result>(method: string, params?: unknown): Promise<Result>;
  daemon?: { server?: boolean } | null;
};

type NativeInventory = (token: string) => Promise<McpListResult | null>;

/** The attached client and its local native token are a matched pair. */
export async function readInventory(
  client: InventoryPeer,
  attached: { client: InventoryPeer | null; token: string } | null,
  native?: NativeInventory,
): Promise<McpListResult> {
  if (native && attached?.client === client && attached.token && !client.daemon?.server) {
    const result = await native(attached.token);
    if (result) return result;
  }
  return client.call<McpListResult>("mcp.list");
}

/** Only the latest refresh on the current view may publish a result or error. */
export function inventoryRequests() {
  let generation = 0;
  let selection = 0;
  return {
    retire() {
      generation++;
      selection++;
    },
    activeSelection() {
      const active = selection;
      return () => active === selection;
    },
    async refresh(
      read: () => Promise<McpListResult>,
      show: (inventory: McpListResult) => void,
      fail: (reason: unknown) => void,
    ) {
      const request = ++generation;
      try {
        const inventory = await read();
        if (request === generation) show(inventory);
      } catch (error) {
        if (request === generation) fail(error);
      }
    },
  };
}

/** A manual test starts a separate connection. Only the selected listing updates Installed. */
export async function testConnector(
  client: InventoryPeer,
  name: string,
  current: () => boolean,
  report: (status: McpStatus) => void,
  refresh: () => Promise<void>,
): Promise<void> {
  const result = await client.call<McpStatus>("mcp.test", { name });
  if (!current()) return;
  report(result);
  await refresh();
}

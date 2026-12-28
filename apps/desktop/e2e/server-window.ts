// A window connected to a server, for the specs: the native relay's commands answer from the fake
// daemon, whose handshake says it is a server.
import type { HandshakeResult } from "@imperium/protocol";
import type { Page } from "@playwright/test";

import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, type NativeCommands } from "./fixtures.ts";

/** Opens Settings on its Servers section. */
export async function openServers(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Phone, servers and API", exact: true }).click();
  return settings;
}

/** Answers the relay's commands from `daemon`. */
/** `minor` makes it an older daemon of that protocol minor. */
export async function pretendServer(native: NativeCommands, daemon: FakeDaemon, minor?: number) {
  const handshake = await daemon.dispatch("system.handshake", {});
  if ("error" in handshake) throw new Error("The fixture did not supply a handshake.");
  native
    .on("remote_open", ({ name }) => name ? { ...(handshake.result as HandshakeResult), server: true, ...(minor === undefined ? {} : { protocol: { major: 0, minor } }) } : null)
    .on("remote_call", async ({ method, params }) => {
      const answer = await daemon.dispatch(String(method), params);
      if ("error" in answer) throw new Error(answer.error.message);
      return answer.result;
    })
    .on("remote_close", () => null);
}

/** What the server got of `method` over the native relay, in order. */
export const relayed = (native: NativeCommands, method: string) =>
  native.calls.filter(({ command, args }) => command === "remote_call" && args.method === method).map(({ args }) => args.params);

/** Connects the window to the server `example`, as another window choosing it does. */
export async function switchFromAnotherWindow(page: Page) {
  await page.evaluate(() => {
    const key = "imperium.desktopServer";
    localStorage.setItem(key, "example");
    window.dispatchEvent(new StorageEvent("storage", { key, newValue: "example" }));
  });
  await expect(page.getByRole("banner").getByText("Server", { exact: true })).toBeVisible();
}

/** Returns the window to the daemon on this computer, as another window choosing it does. */
export async function returnToLocal(page: Page) {
  await page.evaluate(() => {
    const key = "imperium.desktopServer";
    localStorage.removeItem(key);
    window.dispatchEvent(new StorageEvent("storage", { key, newValue: null }));
  });
  await expect(page.getByRole("banner").getByText("Server", { exact: true })).toHaveCount(0);
  await expect(page.getByRole("list", { name: "Sessions in demo" })).toBeVisible();
}

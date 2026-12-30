// Settings, Devices: pairing a phone from the desktop, with the native command answered
// by the test.

import { expect, test } from "./fixtures";
import { openApp } from "./journeys/journey.ts";

test("the panel shows the code, the link and what the phone may do, and the box renews the code", async ({ page, daemon, native }) => {
  let made = 0;
  native.on("phone_pair_link", () => ({ link: `imperium-pair:2?test-${++made}`, expires_in_s: 120, modules: [[true, false], [false, true]] }));
  daemon.on("remote.status", () => ({ on: true, relay: "relay.example.net", account_email: "pat@example.com", fingerprint: "0a0b" }));
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Devices", exact: true }).click();

  await expect(settings.getByText("The phone may read and approve.")).toBeVisible();
  await settings.getByRole("button", { name: "Pair a phone" }).click();
  const link = settings.getByRole("textbox", { name: "Pairing link" });
  await expect(link).toHaveValue("imperium-pair:2?test-1");
  await expect(settings.getByRole("img", { name: /QR code of the pairing link/ })).toBeVisible();
  await expect(settings.getByText("stays valid for 2 minutes")).toBeVisible();
  const box = settings.getByRole("checkbox", { name: "Let this phone resume agents and start their suggestions" });
  await expect(box).not.toBeChecked();

  await box.check();
  await expect(link).toHaveValue("imperium-pair:2?test-2");
  const token = daemon.connection().token;
  expect(native.calls.map((call) => call.args)).toEqual([
    { scopes: [], daemon: token },
    { scopes: ["read", "approve", "resume"], daemon: token },
  ]);

  await settings.getByRole("button", { name: "Close", exact: true, expanded: true }).click();
  await expect(link).toHaveCount(0);
});

// A mod switches the shown session only on the user's press inside it, without losing what was
// typed, and the permission buttons of the session it shows ignore an immediate click. Runs as a
// browser preview, where a mod's frame takes its document from `srcdoc`; the last part runs as the
// desktop app, where the frame page asks for it.

import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import type { ModListResult } from "@imperium/protocol";

import type { Page } from "@playwright/test";

import { fakeSession } from "./fake-daemon.ts";
import { expect, LAYOUT, SETTINGS, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

const SOURCE = `
import { defineMod } from "@imperium/mod-sdk";
export default defineMod({ activate(ctx) {
  const line = document.createElement("p");
  const early = document.createElement("p");
  const button = document.createElement("button");
  button.textContent = "Show the other";
  button.onclick = async () => {
    const first = await ctx.sessions.select("s2");
    await new Promise((done) => setTimeout(done, 700));
    line.textContent = "answers " + first + " " + (await ctx.sessions.select("s1"));
  };
  document.body.append(button, line, early);
  const unasked = async () => {
    if (!(await ctx.sessions.list()).some((s) => s.sessionId === "s2")) return setTimeout(unasked, 50);
    early.textContent = "unasked " + (await ctx.sessions.select("s2"));
  };
  unasked();
} });
`;

const PANEL = "mod:picker:main";

// The frame page the desktop app serves (mod_frames.rs), also keeping the document it was sent.
const rust = readFileSync(resolve(import.meta.dirname, "../src-tauri/src/mod_frames.rs"), "utf8");
const framePage = /const PAGE: &str = r#"([\s\S]*?)"#;/.exec(rust)![1]!.replace("document.open();", "window.__html = message.data.html; document.open();");
const serveFramePage = (page: Page) =>
  page.route("**/frame.html", (route) => route.fulfill({ contentType: "text/html", body: framePage }));

test.use({
  tauri: false,
  store: {
    settings: SETTINGS,
    layout: { ...LAYOUT, arrangement: [LAYOUT.arrangement[0]!, { id: "main", panels: ["session", PANEL] }] },
  },
});

test.beforeEach(({ daemon }) => {
  daemon.sessions = [fakeSession("s1", "Fix the parser"), fakeSession("s2", "Write the docs")];
  daemon.on("mods.list", (): ModListResult => ({
    mods: [
      {
        id: "picker",
        name: "Picker",
        version: "1.0.0",
        permissions: ["sessions:read", "sessions:select"],
        panels: [{ id: "main", title: "Picker", slot: "sidebar.right" }],
        bundled: false,
        source: SOURCE,
        installed_from: null,
        opt_in: false,
      } as ModListResult["mods"][number],
    ],
    problems: [],
  }));
});

test("a mod switches once per press, and the unsent message stays with its session", async ({ page }) => {
  await openApp(page);
  const mod = page.frameLocator('iframe[title="Picker: main"]');
  await expect(mod.getByText("unasked false")).toBeVisible();
  await messageBox(page).fill("half-written");

  await mod.getByRole("button", { name: "Show the other" }).click();
  await expect(mod.getByText("answers true false")).toBeVisible();
  await expect(messageBox(page)).toHaveValue("");

  await panel(page, "Projects").getByRole("button", { name: /Fix the parser/ }).first().click();
  await expect(messageBox(page)).toHaveValue("half-written");
});

test("a mod's frame is built with every theme token of the contract, its colours opaque", async ({ page }) => {
  await openApp(page);
  const mod = page.frameLocator('iframe[title="Picker: main"]');
  await expect(mod.getByText("unasked false")).toBeVisible();
  const tokens = await mod.locator(":root").evaluate((root) => {
    const names = ["--bg", "--panel", "--fg", "--muted", "--border", "--accent", "--ok", "--danger", "--space", "--radius"];
    const style = getComputedStyle(root);
    return Object.fromEntries(names.map((name) => [name, style.getPropertyValue(name).trim()]));
  });
  for (const [name, value] of Object.entries(tokens)) expect(value, name).not.toBe("");
  // The border is a tint of the surface it lies on, by design; every other colour is solid.
  for (const name of ["--bg", "--panel", "--fg", "--muted", "--accent", "--ok", "--danger"]) {
    expect(tokens[name], name).toMatch(/^#(?:[0-9a-f]{3}){1,2}$|^rgb\([^/]*\)$/i);
  }
});

test("Allow ignores a click made just after a mod's switch", async ({ page, daemon }) => {
  await openApp(page);
  const mod = page.frameLocator('iframe[title="Picker: main"]');
  await expect(mod.getByText("unasked false")).toBeVisible();
  daemon.emit("s2", { type: "permission_requested", request_id: 7, tool: "run_command", summary: "cargo publish" });

  const start = Date.now();
  await page.clock.setFixedTime(start);
  await mod.getByRole("button", { name: "Show the other" }).click();
  const allow = panel(page, "Session").getByRole("button", { name: "Allow", exact: true });
  const answered = () => daemon.calls.filter((call) => call.method === "session.respond").length;
  await allow.click();
  await expect(allow).toBeVisible();
  expect(answered()).toBe(0);

  await page.clock.setFixedTime(start + 1000);
  await allow.click();
  await expect.poll(answered).toBe(1);
});

test.describe("desktop frame handshake", () => {
  test.use({ tauri: true });

  test.beforeEach(async ({ page }) => {
    await serveFramePage(page);
    await openApp(page);
    await expect(page.frameLocator('iframe[title="Picker: main"]').getByText("unasked false")).toBeVisible();
  });

  const frameOf = async (page: Page) => (await (await page.locator('iframe[title="Picker: main"]').elementHandle())!.contentFrame())!;

  test("a started frame gets no second document and no second port", async ({ page }) => {
    const mod = page.frameLocator('iframe[title="Picker: main"]');
    await messageBox(page).fill("half-written");
    const frame = await frameOf(page);
    const documents = await frame.evaluate(async () => {
      let sent = 0;
      addEventListener("message", (message) => void (message.data?.kind === "imperium.frame" && sent++));
      parent.postMessage({ kind: "imperium.frame-ready" }, "*");
      await new Promise((done) => setTimeout(done, 500));
      return sent;
    });
    expect(documents).toBe(0);

    // A press in the mod leaves the page active; wait until the press itself is too old to count.
    await mod.getByText("unasked false").click();
    await page.waitForTimeout(1100);
    // Even with the frame's token, a second port is not listened to.
    await frame.evaluate(async () => {
      const token = /token: "([^"]+)"/.exec((window as unknown as { __html: string }).__html)![1];
      const channel = new MessageChannel();
      parent.postMessage({ kind: "imperium.gesture-port", token }, "*", [channel.port2]);
      channel.port1.postMessage({ kind: "gesture" });
      channel.port1.postMessage({ kind: "request", id: 99, method: "sessions.select", params: { sessionId: "s2" } });
      await new Promise((done) => setTimeout(done, 500));
    });
    await expect(messageBox(page)).toHaveValue("half-written");

    // The frame's own port still works.
    await mod.getByRole("button", { name: "Show the other" }).click();
    await expect(mod.getByText("answers true false")).toBeVisible();
  });

  test("a frame the app moves in the page starts again", async ({ page }) => {
    const mod = page.frameLocator('iframe[title="Picker: main"]');
    await page.locator('iframe[title="Picker: main"]').evaluate((frame) => frame.parentElement!.appendChild(frame));
    await expect(mod.getByText("unasked false")).toBeVisible();
    await mod.getByRole("button", { name: "Show the other" }).click();
    await expect(mod.getByText("answers true false")).toBeVisible();
  });
});

// A frame starts on its own: it can say it is ready and offer its port before React gets to the work
// it puts off. Here that work is always late once the frame is in the page, whatever the engine.
for (const tauri of [true, false]) {
  test.describe(`a frame that starts at once (${tauri ? "desktop app" : "browser preview"})`, () => {
    test.use({ tauri });

    test("is heard", async ({ page }) => {
      await page.addInitScript(() => {
        const post = MessagePort.prototype.postMessage;
        // React's scheduler wakes itself with a `null` message on a port of its own.
        MessagePort.prototype.postMessage = function (this: MessagePort, ...sent: unknown[]) {
          const send = () => post.apply(this, sent as Parameters<typeof post>);
          if (sent[0] === null && document.querySelector("iframe")) setTimeout(send, 500);
          else send();
        };
      });
      await serveFramePage(page);
      await openApp(page);
      await expect(page.frameLocator('iframe[title="Picker: main"]').getByText("unasked false")).toBeVisible();
    });
  });
}

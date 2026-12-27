// What is typed for one daemon is never saved on another (#886): a window or form that holds a draft
// drops it when the window switches between a server and this computer, and keeps it while the same
// daemon is only away. And what needs this computer's own files or shell is not offered on a server.
import type { ConfigEntry, TableModelConfig } from "@imperium/protocol";
import type { Page } from "@playwright/test";

import { FakeFiles } from "./fake-files.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";
import { openServers, pretendServer, relayed, returnToLocal, switchFromAnotherWindow } from "./server-window.ts";

test("a new environment drafted for a server is dropped by a switch, and kept while its own daemon is away", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("button", { name: "New environment" }).click();
  const dialog = page.getByRole("dialog", { name: "New environment" });
  const name = dialog.getByRole("textbox", { name: "Name" });
  await name.fill("Server only");
  await returnToLocal(page);
  await expect(name).toHaveValue("");
  await expect(dialog.getByRole("button", { name: "Create", exact: true })).toBeDisabled();

  await name.fill("Local draft");
  daemon.drop();
  await expect(page.getByText("Imperium Core is not connected.").first()).toBeVisible();
  await expect(name).toHaveValue("Local draft");
  expect(daemon.called("environments.create")).toEqual([]);
});

test("model settings drafted for a server are dropped by a switch", async ({ page, daemon, native }) => {
  const saved = { alias: null, card: null, enabled: null, tier: null, tags: null, context_window: null, input_usd_per_mtok: null, output_usd_per_mtok: null };
  const row: TableModelConfig = {
    id: "sage", spec: "cloud:sage", location: "cloud", endpoint_configured: true, saved,
    effective: { ...saved, enabled: true, tier: "standard", tags: [] },
  };
  const config = await daemon.dispatch("models.config", {});
  if ("error" in config) throw new Error("The fixture has no model configuration.");
  daemon.on("models.config", () => ({ ...(config.result as object), table: [row] }));
  await pretendServer(native, daemon);
  await openApp(page);
  await switchFromAnotherWindow(page);
  await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
  const dialog = page.getByRole("dialog", { name: "Models" });
  await dialog.getByRole("button", { name: /sage/ }).first().click();
  await dialog.getByRole("textbox", { name: "Display name" }).fill("Server only");
  await returnToLocal(page);
  await dialog.getByRole("button", { name: /sage/ }).first().click();
  await expect(dialog.getByRole("textbox", { name: "Display name" })).toHaveValue("");
  expect(daemon.called<{ dry_run?: boolean }>("models.set_config").filter((call) => !call.dry_run)).toEqual([]);
});

test("a search in the model browser does not carry over to another daemon", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  await openApp(page);
  await switchFromAnotherWindow(page);
  await page.getByRole("banner").getByRole("button", { name: "Model browser" }).click();
  const search = page.getByRole("dialog", { name: "Model browser" }).getByLabel("Search models on Hugging Face");
  await search.fill("tiny");
  await returnToLocal(page);
  await expect(search).toHaveValue("");
});

test("each daemon keeps its own unsent first message", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  await openApp(page);
  await switchFromAnotherWindow(page);
  const start = async () => {
    await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
    return panel(page, "Session").getByLabel("First message");
  };
  await (await start()).fill("Only for the server");
  await returnToLocal(page);
  await expect(await start()).toHaveValue("");
  await switchFromAnotherWindow(page);
  await expect(await start()).toHaveValue("Only for the server");
  expect(daemon.called("session.create")).toEqual([]);
});

test("a setting half typed for a server is not saved on this computer", async ({ page, daemon, native }) => {
  const row: ConfigEntry = {
    key: "harness.example", section: "harness", label: "Example text", description: "", kind: "string", options: [], default: null, value: "saved",
    source: "user", restart: false,
  };
  daemon.config = [row];
  await pretendServer(native, daemon);
  native.on("remote_profiles", () => ({ ssh: false, profiles: [] }));
  await openApp(page);
  await switchFromAnotherWindow(page);
  const settings = await openServers(page);
  const search = settings.getByRole("searchbox", { name: "Search settings" });
  await search.fill("Example text");
  const field = settings.getByRole("textbox", { name: "Example text" });
  await field.fill("only for the server");
  await returnToLocal(page);
  await expect(field).toHaveValue("saved");
  await search.focus();
  expect(daemon.called("config.set")).toEqual([]);
});

test("a mod looked up for a server is not installed on this computer after a switch", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  native.on("remote_profiles", () => ({ ssh: false, profiles: [] }));
  await openApp(page);
  await switchFromAnotherWindow(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Appearance", exact: true }).click();
  await settings.getByRole("button", { name: "Install a mod…" }).click();
  const source = settings.getByRole("group", { name: "Install a mod" }).getByLabel("Git URL or folder");
  await source.fill("https://example.test/mod.git");
  await returnToLocal(page);
  await expect(source).toHaveValue("");
});

/** Reports files dropped on the message box, as the desktop window does: with this computer's paths. */
async function dropOnComposer(page: Page, paths: string[]) {
  const box = (await messageBox(page).boundingBox())!;
  await page.evaluate(
    ({ paths, x, y }) => {
      const app = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const position = { x: x * window.devicePixelRatio, y: y * window.devicePixelRatio };
      return app.invoke("plugin:event|emit", { event: "tauri://drag-drop", payload: { paths, position } });
    },
    { paths, x: box.x + box.width / 2, y: box.y + box.height / 2 },
  );
}

// A server from before chunked uploads (protocol minor 131) keeps the refusal; a current one takes the files.
test("picked and dropped files are not attached on a server too old for uploads, which says why", async ({ page, daemon, native }) => {
  daemon.on("session.attach", () => ({ id: "a1", name: "notes.txt", kind: "file", size_bytes: 1 }));
  native.on("plugin:dialog|open", () => ["/home/me/notes.txt"]);
  await pretendServer(native, daemon, 130);
  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first().click();
  const session = panel(page, "Session");
  const attach = session.getByRole("button", { name: "Attach files" });
  await expect(attach).toHaveAttribute("aria-disabled", "true");
  await expect(attach).toHaveAccessibleDescription(/cannot be attached on a server yet/);
  await attach.press("Enter");
  expect(native.calls.filter(({ command }) => command === "plugin:dialog|open")).toEqual([]);

  await dropOnComposer(page, ["/home/me/notes.txt"]);
  const reason = session.getByRole("status").filter({ hasText: "Files on this computer cannot be attached on a server yet" });
  await expect(reason).toBeVisible();
  await session.getByRole("button", { name: "Dismiss" }).click();
  await expect(reason).toHaveCount(0);
  expect(relayed(native, "session.attach")).toEqual([]);
  expect(daemon.called("session.attach")).toEqual([]);
});

test("a server that takes uploads does not block attaching", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first().click();
  const attach = panel(page, "Session").getByRole("button", { name: "Attach files" });
  await expect(attach).toBeEnabled();
  await expect(attach).not.toHaveAttribute("aria-disabled", "true");
});

test("the terminal and Reveal in folder are not offered on a server, with the reason", async ({ page, daemon, native }) => {
  new FakeFiles(daemon).set("src/main.rs", { kind: "text", text: "fn main() {}\n" });
  native.on("reveal_file", () => null);
  await pretendServer(native, daemon);
  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first().click();
  const open = async (name: string) => {
    await page.keyboard.press("ControlOrMeta+k");
    const palette = page.getByRole("dialog", { name: "Command palette" });
    await palette.getByRole("combobox", { name: "Search commands" }).fill(`Open ${name}`);
    await palette.getByRole("option", { name: new RegExp(`Open ${name}`) }).first().click();
    return panel(page, name);
  };
  const terminal = await open("Terminal");
  await expect(terminal.getByText("Not available on a server")).toBeAttached();
  await expect(terminal.getByRole("button", { name: "New terminal" })).toHaveCount(0);

  const files = await open("Files");
  await files.getByRole("combobox", { name: "Find a file" }).fill("main");
  await page.getByRole("listbox", { name: "Matching files" }).getByRole("option", { name: /main\.rs/ }).click();
  await expect(files.getByRole("textbox", { name: "Contents of main.rs" })).toBeVisible();
  await files.getByRole("button", { name: "Files options" }).click();
  const reveal = page.getByRole("menuitem", { name: "Reveal in folder" });
  await expect(reveal).toBeDisabled();
  await expect(reveal).toContainText("The file is on the server, not on this computer.");
  expect(native.calls.filter(({ command }) => command === "reveal_file")).toEqual([]);
});

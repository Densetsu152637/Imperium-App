// The Files panel (stages 7a and 7b of the terminal and file panes plan) on the fake daemon: closed
// by default and opened from the palette, the shortcut and Settings; the folder tree (listing,
// expanding, opening, marks, Show ignored, the keyboard between tree and viewer); quick open over
// the session's files; a file read-only and highlighted; hostile content drawn as text; the cap, binary, image,
// encoding and marker states; copy; re-reading on an edit event, focus and Refresh; the states
// that need no file (no session, nothing open, error, offline). The journey ends with the axe and
// reduced-transparency checks. Selects by role and accessible name.

import type { Locator, Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import { FakeFiles, PIXEL_PNG } from "./fake-files.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";
import { captureMatrix } from "./matrix.ts";
import { expectReducedTransparency, reduceTransparency } from "./transparency.ts";

const MIB = 1024 * 1024;

test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark" });

const MAIN_RS = 'fn main() {\n    let answer = 42;\n    println!("hello {answer}");\n}\n';

/** The daemon's files for most checks. */
function seed(daemon: ConstructorParameters<typeof FakeFiles>[0]): FakeFiles {
  return new FakeFiles(daemon)
    .set("src/main.rs", { kind: "text", text: MAIN_RS })
    .set("src/hostile.html", {
      kind: "text",
      text: '<script>window.__pwned = 1; alert("pwned")</script>\n<img src="http://sentinel.invalid/pixel.png" onerror="window.__pwned = 2">\n',
    })
    .set("src/trojan.js", { kind: "text", text: 'const access = "user‮ // hidden​";\n' })
    .set("docs/utf16.txt", { kind: "text", text: "wide text\n", encoding: "utf-16le", note: "2 invalid bytes are shown as U+FFFD." })
    .set("assets/data.bin", { kind: "binary", size: 4096, note: "The file holds a NUL byte, so it is not text." })
    .set("assets/pixel.png", { kind: "image", size: 70, mime: "image/png", data: PIXEL_PNG })
    .setLarge("logs/big.log", 5 * MIB);
}

/** Opens the panel from the palette and returns it. */
async function openFiles(page: Page): Promise<Locator> {
  const files = panel(page, "Files");
  await expect(files).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("combobox", { name: "Search commands" }).fill("Open Files");
  await palette.getByRole("option", { name: /Open Files/ }).first().click();
  await expect(files).toBeVisible();
  return files;
}

/** Finds a file by name in the panel's quick open and opens it. */
async function quickOpen(page: Page, files: Locator, query: string, name: RegExp | string): Promise<void> {
  const field = files.getByRole("combobox", { name: "Find a file" });
  await field.fill(query);
  await page.getByRole("listbox", { name: "Matching files" }).getByRole("option", { name }).click();
}

const contents = (files: Locator, name: string): Locator => files.getByRole("textbox", { name: `Contents of ${name}` });

test("Files: closed by default, opened from the palette, read-only and highlighted; hostile content is only text", async ({ page, daemon }) => {
  seed(daemon);
  const dialogs: string[] = [];
  const requests: string[] = [];
  page.on("dialog", (dialog) => {
    dialogs.push(dialog.message());
    void dialog.dismiss();
  });
  page.on("request", (request) => requests.push(request.url()));
  await openApp(page);

  // Closed by default; the palette opens it, and it starts empty.
  const files = await openFiles(page);
  await expect(files.getByText("No file open")).toBeVisible();

  // Quick open finds a file; it opens highlighted and read-only.
  await quickOpen(page, files, "main", /src\/main\.rs|main\.rs/);
  const code = contents(files, "main.rs");
  await expect(code).toContainText("let answer = 42;");
  await expect(code).toHaveAttribute("aria-readonly", "true");
  await expect(code).toHaveAttribute("contenteditable", "false");
  await expect.poll(() => files.locator(".files-viewer .tok-keyword").count()).toBeGreaterThan(0);
  await expect(files.getByText(/5 lines|4 lines/)).toBeVisible();
  await expect(files.getByText("UTF-8")).toBeVisible();

  // A file of markup and script shows as source and runs nothing.
  await quickOpen(page, files, "hostile", /hostile\.html/);
  await expect(contents(files, "hostile.html")).toContainText('<img src="http://sentinel.invalid/pixel.png"');
  await expect(files.getByRole("img", { name: "hostile.html" })).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
  expect(dialogs).toEqual([]);
  expect(requests.filter((url) => url.includes("sentinel.invalid"))).toEqual([]);

  // A file name with a quick-open line number lands on that line and marks it.
  await quickOpen(page, files, "main.rs:3", /main\.rs/);
  await expect(files.locator(".files-target-line")).toContainText("println!");

  // Search and go to line, from the header menu.
  await files.getByRole("button", { name: "Files options" }).click();
  await page.getByRole("menuitem", { name: "Find in file" }).click();
  const find = files.getByRole("textbox", { name: "Find" });
  await expect(find).toBeFocused();
  await find.fill("answer");
  await find.press("Enter");
  await expect(files.locator(".cm-searchMatch")).not.toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(find).toHaveCount(0);

  // The journey's end state: accessible, and without blur in reduced transparency.
  await reduceTransparency(page);
  await expectReducedTransparency(page);
  await expectAccessible(page, "files");
});

test("Files: the tree lists, expands and opens files; marks names, links and special files; Show ignored; the keyboard moves between tree and viewer; Reveal in folder", async ({ page, daemon, native }) => {
  const fake = seed(daemon)
    .set("src/evil‮txt.js", { kind: "text", text: "// evil\n" })
    .set("target/debug/app.d", { kind: "text", text: "built\n" })
    .ignore("target")
    .entry("", { name: "outside", kind: "link", link_outside: true })
    .entry("", { name: "pipe", kind: "other" });
  await openApp(page);
  const files = await openFiles(page);

  // The root is open, folders first; the ignored folder is not listed.
  const tree = files.getByRole("tree", { name: "Folders of the session" });
  const item = (name: string | RegExp) => tree.getByRole("treeitem", { name });
  await expect(item(/^demo/)).toHaveAttribute("aria-expanded", "true");
  await expect(item(/^src/)).toHaveAttribute("aria-expanded", "false");
  await expect(item(/^target/)).toHaveCount(0);
  await expect(item(/^outside/)).toContainText("link to outside the folder");
  await expect(item(/^outside/)).toHaveAttribute("aria-disabled", "true");
  await expect(item(/^pipe/)).toContainText("special file");

  // A click expands a folder and opens a file in the viewer, marked selected.
  await item(/^src/).click();
  await expect(item(/^src/)).toHaveAttribute("aria-expanded", "true");
  await item(/^main\.rs/).click();
  await expect(contents(files, "main.rs")).toContainText("let answer = 42;");
  await expect(item(/^main\.rs/)).toHaveAttribute("aria-selected", "true");

  // Reveal in folder asks the app's own command for the open file by root and relative path; a refusal is said.
  const revealed: unknown[] = [];
  native.on("reveal_file", (args) => {
    revealed.push(args);
    throw new Error("the path leads outside the session's folder");
  });
  await files.getByRole("button", { name: "Files options" }).click();
  await page.getByRole("menuitem", { name: "Reveal in folder" }).click();
  await expect(files.getByRole("alert").filter({ hasText: "Could not reveal the file: the path leads outside the session's folder" })).toBeVisible();
  expect(revealed).toEqual([expect.objectContaining({ sessionId: "s1", root: 0, path: "src/main.rs" })]);

  // A name with a right-to-left override shows the marker, never the reordered text.
  const evil = item(/^evil/);
  await expect(evil).toContainText("evil‹U+202E›txt.js");
  await expect(evil).toContainText("name has hidden characters");

  // Show ignored lists the ignored folder, marked; Hide ignored takes it away again.
  const menu = files.getByRole("button", { name: "Files options" });
  await menu.click();
  await page.getByRole("menuitem", { name: "Show ignored files" }).click();
  await expect(item(/^target/)).toContainText("ignored");
  expect(fake.lists.some((list) => list.showIgnored)).toBe(true);
  await item(/^target/).click();
  await expect(item(/^debug/)).toBeVisible();
  await menu.click();
  await page.getByRole("menuitem", { name: "Hide ignored files" }).click();
  await expect(item(/^target/)).toHaveCount(0);

  // The keyboard: arrows move and expand, Enter opens a file and moves to the viewer, Escape comes back.
  await item(/^src/).focus();
  await page.keyboard.press("ArrowLeft");
  await expect(item(/^src/)).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("ArrowRight");
  await expect(item(/^src/)).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("ArrowRight");
  await expect(item(/^evil/)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(item(/^main\.rs/)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(item(/^trojan\.js/)).toBeFocused();
  await page.keyboard.press("Enter");
  const trojan = contents(files, "trojan.js");
  await expect(trojan).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(item(/^trojan\.js/)).toBeFocused();
  // Space opens a file and leaves the keyboard in the tree.
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press(" ");
  await expect(contents(files, "main.rs")).toBeVisible();
  await expect(item(/^main\.rs/)).toBeFocused();
});

test("Files: the large-file, binary, image, encoding and marker states", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const files = await openFiles(page);

  // A 5 MiB file shows its first 4 MiB, in 1 MiB reads, and says so.
  await quickOpen(page, files, "big.log", /big\.log/);
  await expect(files.getByText("Showing the first 4 MiB of 5 MiB. The rest is not loaded.")).toBeVisible();
  await expect(files.getByText("highlighting off")).toBeVisible();
  expect(fake.reads.filter((read) => read.path === "logs/big.log").map((read) => read.offset)).toEqual([0, MIB, 2 * MIB, 3 * MIB]);

  // A binary file is a card, not text.
  await quickOpen(page, files, "data.bin", /data\.bin/);
  await expect(files.getByText("Binary file")).toBeVisible();
  await expect(files.getByText(/The file holds a NUL byte/)).toBeVisible();
  await expect(files.getByRole("textbox")).toHaveCount(0);

  // An image shows as an image.
  await quickOpen(page, files, "pixel.png", /pixel\.png/);
  const image = files.getByRole("img", { name: "pixel.png" });
  await expect(image).toBeVisible();
  expect(await image.evaluate((element) => (element as HTMLImageElement).naturalWidth)).toBe(1);

  // An encoding and the daemon's note about it are shown.
  await quickOpen(page, files, "utf16", /utf16\.txt/);
  await expect(contents(files, "utf16.txt")).toContainText("wide text");
  await expect(files.getByText("UTF-16 LE")).toBeVisible();
  await expect(files.getByText("2 invalid bytes are shown as U+FFFD.")).toBeVisible();

  // Bidirectional and zero-width characters are drawn as markers, with a notice.
  await quickOpen(page, files, "trojan", /trojan\.js/);
  await expect(files.getByText(/1 bidirectional control character and 1 zero-width character, shown as markers/)).toBeVisible();
  await expect(files.locator('.files-marker[data-name="Right-to-left override"]')).toHaveText("U+202E");
  await expect(files.locator('.files-marker[data-name="Zero-width space"]')).toHaveText("U+200B");

  await expectAccessible(page, "files");
});

test("Files: copy path, and the file is read again on an edit event, on focus and on Refresh", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await page.addInitScript(() => {
    const copied: string[] = [];
    (window as unknown as { __copied: string[] }).__copied = copied;
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async (text: string) => void copied.push(text) }, configurable: true });
  });
  await openApp(page);
  const files = await openFiles(page);
  await quickOpen(page, files, "main", /main\.rs/);
  const code = contents(files, "main.rs");
  await expect(code).toContainText("let answer = 42;");

  // Copy path and Copy relative path.
  const menu = files.getByRole("button", { name: "Files options" });
  await menu.click();
  await page.getByRole("menuitem", { name: "Copy path" }).click();
  await expect(files.getByRole("status").filter({ hasText: "Copied the path." })).toBeVisible();
  await menu.click();
  await page.getByRole("menuitem", { name: "Copy relative path" }).click();
  await expect(files.getByRole("status").filter({ hasText: "Copied the relative path." })).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as { __copied: string[] }).__copied)).toEqual(["/work/demo/src/main.rs", "src/main.rs"]);

  const readsOf = () => fake.reads.filter((read) => read.path === "src/main.rs").length;
  const edit = (callId: string, path: string) => {
    daemon.emit("s1", { type: "tool_started", call_id: callId, tool: "write_file", summary: `write ${path}`, arguments: JSON.stringify({ path, content: "x" }) });
    daemon.emit("s1", { type: "tool_finished", call_id: callId, ok: true, output: "wrote it", tool: "write_file" });
  };

  // An edit event that names the open file reads it again and shows the new text.
  fake.set("src/main.rs", { kind: "text", text: MAIN_RS.replace("42", "43") });
  const before = readsOf();
  edit("c1", "src/main.rs");
  await expect(code).toContainText("let answer = 43;");
  expect(readsOf()).toBeGreaterThan(before);

  // An edit event for another file reads nothing; one that changed nothing reads one page and changes nothing.
  const quiet = readsOf();
  edit("c2", "src/other.rs");
  await page.waitForTimeout(400);
  expect(readsOf()).toBe(quiet);
  edit("c3", "src/main.rs");
  await expect.poll(readsOf).toBe(quiet + 1);
  await expect(code).toContainText("let answer = 43;");

  // The window gaining focus, and Refresh, read it again.
  fake.set("src/main.rs", { kind: "text", text: MAIN_RS.replace("42", "44") });
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(code).toContainText("let answer = 44;");
  fake.set("src/main.rs", { kind: "text", text: MAIN_RS.replace("42", "45") });
  await menu.click();
  await page.getByRole("menuitem", { name: "Refresh" }).click();
  await expect(code).toContainText("let answer = 45;");
});

test("Files: the empty, error and offline states, and Toggle files", async ({ page, daemon }) => {
  seed(daemon);
  await openApp(page);

  // The shortcut opens the closed panel and closes it again.
  const files = panel(page, "Files");
  await page.keyboard.press("ControlOrMeta+Shift+f");
  await expect(files).toBeVisible();
  await expect(files.getByRole("button", { name: "Find a file" })).toBeVisible();
  await page.keyboard.press("ControlOrMeta+Shift+f");
  await expect(files).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+Shift+f");

  // A file that cannot be read says what failed, and Try again reads it.
  daemon.on("files.read", () => {
    throw new Error("The file is not readable.");
  });
  const field = files.getByRole("combobox", { name: "Find a file" });
  await field.fill("main");
  await page.getByRole("listbox", { name: "Matching files" }).getByRole("option", { name: /main\.rs/ }).click();
  const failure = files.getByRole("alert").filter({ hasText: "Could not read main.rs" });
  await expect(failure).toContainText("The file is not readable.");
  seed(daemon);
  await failure.getByRole("button", { name: "Try again" }).click();
  await expect(contents(files, "main.rs")).toContainText("let answer = 42;");

  // The daemon away: the content stays, the search says why it is off, and the file is read again on return.
  daemon.drop();
  await expect(files.getByText("Offline", { exact: true })).toBeVisible();
  await expect(files.getByText("Showing the last content read.")).toBeVisible();
  await expect(files.getByRole("combobox", { name: "Find a file" })).toBeDisabled();
  await expect(contents(files, "main.rs")).toContainText("let answer = 42;");
  daemon.resume();
  await page.getByRole("status").filter({ hasText: "Imperium Core is not connected." }).getByRole("button", { name: "Retry" }).click();
  await expect(files.getByText("Showing the last content read.")).toHaveCount(0);
  await expect(files.getByRole("combobox", { name: "Find a file" })).toBeEnabled();
});

test("Files: opens from Settings → Panels, and the journey is the end state of every theme and size", async ({ page, daemon }, testInfo) => {
  seed(daemon);
  await openApp(page);
  await page.keyboard.press("ControlOrMeta+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
  const toggle = settings.getByRole("switch", { name: "Files" });
  await expect(toggle).not.toBeChecked();
  await toggle.click();
  await expect(toggle).toBeChecked();
  await page.keyboard.press("Escape");
  const files = panel(page, "Files");
  await expect(files).toBeVisible();
  await quickOpen(page, files, "main", /main\.rs/);
  await expect(contents(files, "main.rs")).toContainText("let answer = 42;");
  await reduceTransparency(page);
  await expectReducedTransparency(page);
  await expectAccessible(page, "files");
  await captureMatrix(page, testInfo, "files");
});

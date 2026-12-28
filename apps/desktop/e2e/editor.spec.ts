// The Files panel's editor against the fake daemon: saving, undo, replace, guarded and read-only
// files. The relay's own refusals are tested on the native side.

import type { Locator, Page } from "@playwright/test";

import { FakeFiles } from "./fake-files.ts";
import { expect, SETTINGS, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

function seed(daemon: ConstructorParameters<typeof FakeFiles>[0]): FakeFiles {
  const files = new FakeFiles(daemon)
    .set("notes.md", { kind: "text", text: "# Title\nalpha alpha\n" })
    .set(".env", { kind: "text", text: "KEY=1\n" })
    .set(".mcp.json", { kind: "text", text: '{"a":1}\n' })
    .set("config", { kind: "text", text: "[core]\n" });
  files.editable.set("notes.md", {});
  files.editable.set(".env", { needs: "secret" });
  files.editable.set(".mcp.json", { needs: "harness", baseline: '{"a":0}\n' });
  files.editable.set("config", { refusal: "a file of Git's own is not edited here" });
  return files;
}

async function open(page: Page, name: string): Promise<{ files: Locator; code: Locator }> {
  const files = panel(page, "Files");
  if ((await files.count()) === 0) await page.keyboard.press("ControlOrMeta+Shift+f");
  await files.getByRole("combobox", { name: "Find a file" }).fill(name);
  await page.getByRole("listbox", { name: "Matching files" }).getByRole("option", { name }).first().click();
  return { files, code: files.getByRole("textbox", { name: `Contents of ${name}` }) };
}

async function typeAtEnd(page: Page, code: Locator, text: string) {
  await code.click();
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.type(text);
}

test("type, save, dirty dot, undo, replace all, live preview, and leaving by keyboard", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const { files, code } = await open(page, "notes.md");
  await typeAtEnd(page, code, "beta");
  await expect(files.getByText("Unsaved changes")).toBeVisible();
  await expect(files.getByRole("document", { name: "Preview of notes.md" })).toContainText("beta");
  await page.keyboard.press("ControlOrMeta+s");
  await expect.poll(() => fake.text("notes.md")).toBe("# Title\nalpha alpha\nbeta");
  await expect(files.getByText("Unsaved changes")).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+z");
  await expect(files.getByText("Unsaved changes")).toBeVisible();

  await page.keyboard.press("ControlOrMeta+f");
  await files.getByRole("textbox", { name: "Find" }).fill("alpha");
  await files.getByRole("textbox", { name: "Replace" }).fill("omega");
  await files.getByRole("button", { name: "replace all" }).click();
  await expect(code).toContainText("omega omega");

  await code.click();
  await page.keyboard.press("F6");
  await expect(code).not.toBeFocused();
  await code.click();
  await page.keyboard.press("Escape");
  await page.keyboard.press("Tab");
  await expect(code).not.toBeFocused();
});

test("a secret file asks once, a harness file every time with its diff, a refused one is read-only", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const env = await open(page, ".env");
  await typeAtEnd(page, env.code, "A");
  await page.keyboard.press("ControlOrMeta+s");
  await env.files.getByRole("button", { name: "Save anyway" }).click();
  await expect.poll(() => fake.writes.length).toBe(1);
  expect(fake.writes[0].confirmed).toEqual(["secret"]);
  await typeAtEnd(page, env.code, "B");
  await page.keyboard.press("ControlOrMeta+s");
  await expect.poll(() => fake.writes.length).toBe(2);

  const mcp = await open(page, ".mcp.json");
  for (const count of [3, 4]) {
    await typeAtEnd(page, mcp.code, " ");
    await page.keyboard.press("ControlOrMeta+s");
    await expect(mcp.files.getByText("The agent changed this file in this session.")).toBeVisible();
    await expect(mcp.files.getByLabel("Changes to this file")).toContainText('- {"a":0}');
    await mcp.files.getByRole("button", { name: "Save anyway" }).click();
    await expect.poll(() => fake.writes.length).toBe(count);
  }

  const git = await open(page, "config");
  await expect(git.files.getByText("a file of Git's own is not edited here")).toBeVisible();
  await expect(git.code).toHaveAttribute("aria-readonly", "true");
});

test("a save of a file that changed on disk keeps the buffer until Use file", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const { files, code } = await open(page, "notes.md");
  await typeAtEnd(page, code, "mine");
  fake.set("notes.md", { kind: "text", text: "theirs\n" });
  await page.keyboard.press("ControlOrMeta+s");
  await expect(files.getByText("Changed on disk")).toBeVisible();
  await expect(code).toContainText("mine");
  await files.getByRole("button", { name: "Use file" }).click();
  await expect(code).toContainText("theirs");
});

test("tabs switch by keyboard, a dirty one asks before closing, and new file refuses a taken name", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const notes = await open(page, "notes.md");
  await open(page, ".env");
  await open(page, "config");
  const tabs = notes.files.getByRole("tablist", { name: "Open files" }).getByRole("tab");
  await expect(tabs).toHaveCount(3);
  await tabs.last().focus();
  await page.keyboard.press("ArrowRight");
  await expect(tabs.first()).toHaveAttribute("aria-selected", "true");

  await typeAtEnd(page, notes.code, "SENTINEL");
  await notes.files.getByRole("button", { name: "Close notes.md" }).click();
  await notes.files.getByRole("button", { name: "Cancel" }).click();
  await expect(tabs).toHaveCount(3);
  expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain("SENTINEL");

  for (const name of ["notes.md", "made.txt"]) {
    await notes.files.getByRole("button", { name: "New file" }).click();
    await notes.files.getByRole("textbox", { name: "Path of the new file" }).fill(name);
    await notes.files.getByRole("button", { name: "Create" }).click();
    if (name === "notes.md") {
      await expect(notes.files.getByText("A file with that name already exists.")).toBeVisible();
      await notes.files.getByRole("button", { name: "Cancel" }).click();
    }
  }
  await expect.poll(() => fake.text("made.txt")).toBe("");
});

test("a change outside updates a saved text and leaves an unsaved one to be merged", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const notes = await open(page, "notes.md");
  await notes.code.click();
  fake.set("notes.md", { kind: "text", text: "# Title\nfrom outside\n" });
  await expect(notes.code).toContainText("from outside", { timeout: 3000 });

  await typeAtEnd(page, notes.code, "mine");
  fake.set("notes.md", { kind: "text", text: "# Changed\nfrom outside\n" });
  await notes.files.getByRole("button", { name: "Merge" }).click({ timeout: 3000 });
  await expect(notes.code).toContainText("Changed");
  await expect(notes.code).toContainText("mine");
});

const THEME = '{"name":"Mine","colors":{"editor.background":"#101010","editor.foreground":"#f0f0f0"}}';

test("tabs come back after a reload without text; an imported theme recolours and stays", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const notes = await open(page, "notes.md");
  await typeAtEnd(page, notes.code, "SENTINEL");
  await page.keyboard.press("ControlOrMeta+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("button", { name: "General", exact: true }).click();
  await settings.getByLabel("Import a VS Code theme").setInputFiles({ name: "mine.json", mimeType: "application/json", buffer: Buffer.from(THEME) });
  await expect(settings.getByRole("combobox", { name: "Editor theme" })).toHaveValue("Mine");
  await page.keyboard.press("Escape");
  await expect(notes.files.locator(".files-viewer")).toHaveCSS("--code-bg", "#101010");

  page.once("dialog", (dialog) => void dialog.accept());
  await page.reload();
  const files = panel(page, "Files");
  await expect(files.getByRole("tab", { name: "notes.md" })).toBeVisible();
  await expect(files.locator(".files-viewer")).toHaveCSS("--code-bg", "#101010");
  expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain("SENTINEL");
  expect(fake.writes.length).toBe(0);
});

test("auto save waits at a secret file; Keep mine asks first; a deleted file is created again", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const env = await open(page, ".env");
  await page.keyboard.press("ControlOrMeta+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("button", { name: "General", exact: true }).click();
  await settings.getByLabel("Auto save").check();
  await page.keyboard.press("Escape");
  await typeAtEnd(page, env.code, "A");
  await page.waitForTimeout(1500);
  expect(fake.writes.length).toBe(0);

  const notes = await open(page, "notes.md");
  await notes.code.click();
  fake.set("notes.md", { kind: "text", text: "theirs\n" });
  await typeAtEnd(page, notes.code, "mine");
  await notes.files.getByRole("button", { name: "Keep mine" }).click({ timeout: 3000 });
  await notes.files.getByRole("button", { name: "Overwrite" }).click();
  await expect.poll(() => fake.text("notes.md")).toContain("mine");
});

test("files opened one after another show their own text, and none is said to have changed", async ({ page, daemon }) => {
  const fake = new FakeFiles(daemon)
    .set("one.txt", { kind: "text", text: "first\n" })
    .set("two.txt", { kind: "text", text: "second\n" })
    .set("three.txt", { kind: "text", text: "third\n" });
  for (const name of ["one.txt", "two.txt", "three.txt"]) fake.editable.set(name, {});
  await openApp(page);
  for (const [name, text] of [["one.txt", "first"], ["two.txt", "second"], ["three.txt", "third"], ["one.txt", "first"]]) {
    const { files, code } = await open(page, name);
    await expect(code).toHaveText(text);
    await expect(files.getByText("Changed on disk")).toHaveCount(0);
    // Undo never brings in the text of the file opened before.
    await code.click();
    await page.keyboard.press("ControlOrMeta+z");
    await expect(code).toHaveText(text);
  }
  expect(fake.writes).toEqual([]);
});

// The real window's layout: the Files panel has the middle column to itself.
const FILES_COLUMN = {
  arrangement: [
    { id: "left", panels: ["session"] },
    { id: "main", panels: ["files"] },
    { id: "right", panels: ["preview"] },
  ],
  hidden: ["agents", "review", "models", "telemetry", "resources", "usage", "worktrees", "browser", "terminal"],
  introduced: ["files", "terminal"],
  environment: "env-demo",
  session: "s1",
};

// The Files panel as narrow as its column gets (the real window's Files column was 320px when the
// trust question pushed the editor out of the panel).
test.describe("with Files in a column of its own", () => {
  test.use({ store: { settings: SETTINGS, layout: FILES_COLUMN } });

  // A Markdown file has its preview under the source in a narrow panel: two boxes share the room.
  for (const [width, type] of [[320, "txt"], [280, "txt"], [320, "md"], [280, "md"]] as const) {
    test(`at ${width}px the panel's notices leave the editor of a .${type} file in view`, async ({ page, daemon }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      const fake = new FakeFiles(daemon);
      for (let n = 1; n <= 9; n += 1) fake.set(`part-${n}.${type}`, { kind: "text", text: `part ${n}\n` });
      fake.editable.set(`part-1.${type}`, {});
      fake.untrusted = true;
      // As long a folder name as the hosted run's, set before the app can ask for it.
      fake.roots[0] = { ...fake.roots[0], path: "/home/runner/work/_temp/editor-lint-hostile" };
      await openApp(page);
      // Two files open before this one.
      for (const name of [`part-2.${type}`, `part-3.${type}`]) await open(page, name);
      const { files, code } = await open(page, `part-1.${type}`);
      // The panel's own padding takes the rest of the column's width.
      await page.addStyleTag({ content: `.files { max-width: ${width - 18}px !important; }` });

      /** The notice titled `title`: its text has the width, its buttons are under it, nothing sticks out. */
      const laidOut = async (title: string) => {
        const notice = files.locator(".notice-box").filter({ hasText: title });
        await expect(notice).toBeVisible();
        const [box, text, action] = await Promise.all([notice, notice.locator(".notice-text"), notice.locator(".notice-action")].map((one) => one.boundingBox()));
        expect(text!.width).toBeGreaterThan(box!.width * 0.7);
        expect(action!.y).toBeGreaterThanOrEqual(text!.y + text!.height);
        expect(await notice.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0);
      };
      const editorInView = async () => {
        const viewer = files.locator(".files-viewer");
        await expect(viewer).toBeInViewport({ ratio: 0.95 });
        expect((await viewer.boundingBox())!.height).toBeGreaterThanOrEqual(150);
        // Nor do the notices give way altogether.
        expect((await files.locator(".files-notices").boundingBox())!.height).toBeGreaterThanOrEqual(90);
      };
      await laidOut("Trust this project?");
      await expect(files.locator(".notice-box").filter({ hasText: "Trust this project?" })).toContainText("editor-lint-hostile");
      await editorInView();
      // Both answers can be given without scrolling, at the width the real window has.
      if (width === 320) {
        for (const name of ["Trust project", "Not now"]) await expect(files.getByRole("button", { name })).toBeInViewport({ ratio: 1 });
      }

      // With the longest notice as well: the file changes under unsaved text, four buttons.
      await typeAtEnd(page, code, "mine");
      fake.set(`part-1.${type}`, { kind: "text", text: "theirs\n" });
      await page.evaluate(() => window.dispatchEvent(new Event("focus")));
      await laidOut("Changed on disk");
      await laidOut("Trust this project?");
      await editorInView();
      // The preview under a Markdown file's source is a scroll away, not clipped.
      if (type === "md") {
        const preview = files.locator(".md-preview");
        await preview.scrollIntoViewIfNeeded();
        await expect(preview).toBeInViewport({ ratio: 0.8 });
      }
    });
  }
});

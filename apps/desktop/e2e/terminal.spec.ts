// The Terminal panel on the fake terminals (stage 5 of the terminal and file panes plan): typing
// echoes; a reload attaches again and shows earlier output; nothing typed is kept by the app; what a
// shell prints cannot write the clipboard, type a window report back or open a link unasked; the
// keys go to the shell, and Shift+Tab leaves it. The stand-in replaces the app's native relay, so no access
// rule is checked here.

import type { Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import { expect, LAYOUT, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";
import { expectReducedTransparency, reduceTransparency } from "./transparency.ts";

const SENTINEL = "SENTINEL7q4z";
const ADDRESS = "https://example.com/exact?q=1";

test.use({
  viewport: { width: 1440, height: 900 },
  colorScheme: "dark",
  store: {
    layout: {
      ...LAYOUT,
      arrangement: [
        { id: "left", panels: ["projects", "sessions"] },
        { id: "main", panels: ["session", "terminal"] },
      ],
      // The app puts every panel a layout does not name into the middle: left there, they squeeze the
      // terminal out of view, where the emulator does not draw.
      hidden: ["agents", "review", "models", "telemetry", "resources", "usage", "worktrees", "schedules", "preview", "browser", "files"],
      introduced: ["files", "terminal"],
    },
  },
});

const screenOf = (page: Page) => panel(page, "Terminal").getByRole("group", { name: /^Terminal:/ });
const input = (page: Page) => panel(page, "Terminal").getByRole("textbox", { name: "Terminal input" });

/** Everything the page keeps: local storage, the stand-in's app-store writes and every IndexedDB database. */
const kept = (page: Page): Promise<{ storage: string; databases: string; written: number }> =>
  page.evaluate(async () => {
    const entries = (store: Storage) => Object.keys(store).map((key) => `${key}=${store.getItem(key)}`);
    const done = <T>(request: IDBRequest<T>) =>
      new Promise<T>((resolve, reject) => {
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
      });
    const databases = await Promise.all(
      (await indexedDB.databases()).map(async ({ name }) => {
        const database = await done(indexedDB.open(name!));
        const values = await Promise.all(
          [...database.objectStoreNames].map((store) => done(database.transaction(store).objectStore(store).getAll())),
        );
        database.close();
        return JSON.stringify(values);
      }),
    );
    return {
      storage: [...entries(localStorage), ...entries(sessionStorage)].join("\n"),
      databases: databases.join("\n"),
      written: Object.keys(sessionStorage).filter((key) => key.startsWith("__store.")).length,
    };
  });

test("Terminal: echo, replay after a reload, nothing kept, escape sequences held back, links asked about, Shift+Tab leaves", async ({ page, terminals, native }) => {
  await page.addInitScript(() => {
    const writes: unknown[] = [];
    const record = async (value: unknown) => void writes.push(value);
    Object.defineProperty(navigator, "clipboard", { value: { writeText: record, write: record, readText: async () => "" } });
    Object.assign(window, { __clipboard: writes });
  });
  native.on("open_external", () => null);
  await openApp(page);
  const terminal = panel(page, "Terminal");

  // As ConPTY does, the new shell asks where the cursor is before it goes on: it gets an answer.
  terminals.prompt = "\u001b[6n$ ";
  await terminal.getByRole("button", { name: "New terminal" }).click();
  const screen = screenOf(page);
  await expect(screen).toContainText("$");
  await expect.poll(() => terminals.inputs.join("")).toMatch(/\u001b\[\d+;\d+R/);
  await input(page).focus();
  await page.keyboard.type(`echo ${SENTINEL}`);
  await expect(screen).toContainText(`echo ${SENTINEL}`);

  // Nothing typed or printed is stored.
  const before = await kept(page);
  expect(before.written).toBeGreaterThan(0);
  expect(before.storage).not.toContain(SENTINEL);
  expect(before.databases).not.toContain(SENTINEL);

  // A reload attaches to the running terminal and replays what it printed; the query in that
  // output was answered long ago and is not answered again.
  const answered = terminals.inputs.length;
  await page.reload();
  await openApp(page);
  await expect(screenOf(page)).toContainText(`echo ${SENTINEL}`);

  expect(terminals.inputs.length).toBe(answered);

  // OSC 52 writes nothing to the clipboard.
  await terminals.print("t1", "\r\n\u001b]52;c;c2VudGluZWw=\u0007after-osc52\r\n");
  await expect(screen).toContainText("after-osc52");
  expect(await page.evaluate(() => (window as unknown as { __clipboard: unknown[] }).__clipboard)).toEqual([]);

  // A title is set and cleaned, and asking for it back sends nothing. The cursor position report
  // is the control: the emulator's answers do reach the shell.
  const sent = terminals.inputs.length;
  await terminals.print("t1", "\u001b]0;build\u202e log\u0007\u001b[21t\u001b[20t\u001b[6n");
  await expect.poll(() => terminals.inputs.length).toBeGreaterThan(sent);
  await expect(terminal.getByRole("tab", { name: "1: build log" })).toBeVisible();
  for (const reply of terminals.inputs.slice(sent)) expect(reply).toMatch(/^\u001b\[\d+;\d+R$/);

  // An OSC 8 link opens only after the confirmation, with the exact address.
  await terminals.print("t1", `\u001b[2J\u001b[H\u001b]8;;${ADDRESS}\u0007click-here-to-open\u001b]8;;\u0007\r\n`);
  await expect(screen).toContainText("click-here-to-open");
  const hoverLink = async () => {
    // The emulator draws cells, which have no role: the first drawn row holds the link.
    const row = await screen.locator(".xterm-rows > div").first().boundingBox();
    await page.mouse.move(0, 0);
    // Along the line, as a hand moves it: the emulator looks for a link when the pointer reaches
    // another cell, not when it appears again on the one it left.
    await page.mouse.move(row!.x + 90, row!.y + row!.height / 2);
    await page.mouse.move(row!.x + 30, row!.y + row!.height / 2, { steps: 6 });
    await expect(terminal.getByText(ADDRESS)).toBeVisible();
    await page.mouse.down();
    await page.mouse.up();
  };
  const question = page.getByRole("alertdialog", { name: "Open this link?" });
  await hoverLink();
  await expect(question).toContainText(ADDRESS);
  await expect(question).toContainText("click-here-to-open");
  expect(native.calls).toEqual([]);
  await question.getByRole("button", { name: "Cancel" }).click();
  expect(native.calls).toEqual([]);
  await hoverLink();
  await question.getByRole("button", { name: "Open link" }).click();
  await expect.poll(() => native.calls).toEqual([{ command: "open_external", args: { url: ADDRESS } }]);

  // Ctrl+K is the shell's, not the command palette's; Shift+Tab uses normal focus navigation while Tab remains available to the shell.
  await input(page).focus();
  await page.keyboard.press("Control+k");
  await expect.poll(() => terminals.inputs.at(-1)).toBe("\u000b");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("Tab");
  await expect.poll(() => terminals.inputs.at(-1)).toBe("\t");
  await page.keyboard.press("Shift+Tab");
  await expect(input(page)).not.toBeFocused();
  expect(await page.evaluate(() => document.activeElement?.closest('[data-panel="terminal"]') ?? null)).toBeNull();

  await reduceTransparency(page);
  await expectReducedTransparency(page);
  await expectAccessible(page, "terminal");
});

test("Terminal: typing, correcting and pasting at a prompt wider than the terminal", async ({ page, terminals }) => {
  await openApp(page);
  const folder = `~/${"deep/".repeat(30)}`;
  terminals.prompt = `開発者@ホスト 🚀 ${folder} $ `;
  await panel(page, "Terminal").getByRole("button", { name: "New terminal" }).click();
  const rows = screenOf(page).locator(".xterm-rows");
  await expect(rows).toContainText("開発者@ホスト");
  // A new terminal has the keyboard without a click.
  await expect(input(page)).toBeFocused();

  await page.keyboard.type("echo hellp");
  await page.keyboard.press("Backspace");
  await page.keyboard.type("o");
  await expect(rows).toContainText("$ echo hello");
  expect(terminals.inputs.join("")).toBe("echo hellp\u007fo");

  // The wide characters and the emoji take two cells each, and the prompt wraps: the cursor is where
  // a shell that counts so expects it.
  const listed = (await terminals.handle("terminal_list", { sessionId: "s1" })) as { terminals: { cols: number }[] };
  const cells = 6 + 1 + 6 + 1 + 2 + 1 + folder.length + " $ echo hello".length;
  const { cols } = listed.terminals[0]!;
  expect(cells).toBeGreaterThan(cols);
  await terminals.print("t1", "\u001b[6n");
  await expect.poll(() => terminals.inputs.at(-1)).toBe(`\u001b[${Math.floor(cells / cols) + 1};${(cells % cols) + 1}R`);

  const paste = (text: string) =>
    input(page).evaluate((element, data) => {
      const clipboardData = new DataTransfer();
      clipboardData.setData("text/plain", data);
      element.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
    }, text);
  await paste(" wörld \u001b[201~");
  await expect(rows).toContainText("wörld");
  // The escape character is taken out, so pasted text cannot pose as a sequence.
  expect(terminals.inputs.at(-1)).toBe(" wörld [201~");

  // Several lines are asked about while the shell would run each as it arrives.
  const question = page.getByRole("alertdialog", { name: "Paste several lines?" });
  const sent = terminals.inputs.length;
  await paste("one\ntwo");
  await question.getByRole("button", { name: "Cancel" }).click();
  expect(terminals.inputs.length).toBe(sent);
  await paste("one\ntwo");
  await question.getByRole("button", { name: "Paste" }).click();
  await expect.poll(() => terminals.inputs.at(-1)).toBe("one\rtwo");

  // A shell with bracketed paste on gets the lines in one piece, without a question.
  // The query behind it is answered once the emulator has read both, so the mode is on by then.
  const before = terminals.inputs.length;
  await terminals.print("t1", "\u001b[?2004h\u001b[6n");
  await expect.poll(() => terminals.inputs.slice(before).join("")).toMatch(/\u001b\[\d+;\d+R/);
  await paste("one\ntwo");
  await expect.poll(() => terminals.inputs.at(-1)).toBe("\u001b[200~one\rtwo\u001b[201~");
  await expect(question).toHaveCount(0);
});

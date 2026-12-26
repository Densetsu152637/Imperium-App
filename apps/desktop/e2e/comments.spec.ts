// Commenting on the assistant's replies: select text in an assistant message, comment, send, and
// check the text the daemon received. The fake daemon replays a short conversation (a user
// message, two assistant replies and a tool call) and records `session.send`.

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import type { FakeDaemon } from "./fake-daemon.ts";

const REPLY = "The parser drops the last token.\nIt never reads past the delimiter.";
const SECOND = "Second reply about the lexer.";

function conversation(daemon: FakeDaemon, sent: string[], fail = { on: false }): void {
  daemon.on("session.subscribe", () => ({
    history: [
      { agent_id: "root", event: { type: "turn_started", text: "What is wrong with the parser?" } },
      { agent_id: "root", event: { type: "text_delta", text: REPLY } },
      { agent_id: "root", event: { type: "tool_started", call_id: "c1", tool: "read_file", summary: "src/parser.rs", arguments: "{}" } },
      { agent_id: "root", event: { type: "tool_finished", call_id: "c1", ok: true, output: "fn parse() {}", summary: "read 1 line" } },
      { agent_id: "root", event: { type: "text_delta", text: SECOND } },
      { agent_id: "root", event: { type: "turn_completed", usage: { prompt_tokens: 1, completion_tokens: 1, cached_tokens: 0 }, cost_usd: 0, steps: 1 } },
    ],
  }));
  daemon.on("session.send", (params) => {
    if (fail.on) throw new Error("the daemon refused the message");
    sent.push((params as { text: string }).text);
    return null;
  });
}

/** Selects `text` inside the element matching `selector`, as dragging over it would. */
async function select(page: Page, selector: string, text: string): Promise<void> {
  await page.evaluate(
    ([sel, wanted]) => {
      for (const root of document.querySelectorAll(sel)) {
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          const at = node.textContent!.indexOf(wanted);
          if (at < 0) continue;
          const range = document.createRange();
          range.setStart(node, at);
          range.setEnd(node, at + wanted.length);
          const selection = window.getSelection()!;
          selection.removeAllRanges();
          selection.addRange(range);
          return;
        }
      }
      throw new Error(`no text ${wanted}`);
    },
    [selector, text],
  );
}

const assistant = ".message.assistant";

/** How many ranges the review highlight marks (0 where the browser has no custom highlights, so those checks are skipped there). */
const highlighted = (page: Page) =>
  page.evaluate(() => ("highlights" in CSS ? (CSS.highlights.get("review-comment")?.size ?? 0) : -1));

test("a selection in an assistant message is commented, listed, and sent quoted before the text", async ({ page, daemon }) => {
  const sent: string[] = [];
  conversation(daemon, sent);
  await page.goto("/");
  await expect(page.locator(assistant).first()).toBeVisible();

  await select(page, assistant, "drops the last token");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  const input = page.getByLabel("Comment", { exact: true });
  await expect(input).toBeFocused();
  // The excerpt is highlighted while the comment is pending.
  expect([1, -1]).toContain(await highlighted(page));
  await input.fill("Is this the off-by-one?");
  await input.press("Enter");

  const list = page.getByRole("list", { name: "Pending comments" });
  await expect(list.getByRole("listitem")).toHaveCount(1);
  await expect(list).toContainText("drops the last token");
  await expect(list).toContainText("Is this the off-by-one?");
  expect([1, -1]).toContain(await highlighted(page));

  // A second comment, then the first removed and re-added: the numbers follow the order.
  await select(page, assistant, "Second reply");
  const secondOffer = page.getByRole("button", { name: "Comment", exact: true });
  await expect(secondOffer).toBeInViewport({ ratio: 1 });
  await secondOffer.click();
  await expect(input).toBeInViewport({ ratio: 1 });
  await input.fill("And this one?");
  await page.getByLabel("Comment", { exact: true }).press("Enter");
  await expect(list.getByRole("listitem")).toHaveCount(2);
  await page.getByRole("button", { name: "Remove comment 2" }).click();
  await expect(list.getByRole("listitem")).toHaveCount(1);
  expect([1, -1]).toContain(await highlighted(page));
  await select(page, assistant, "Second reply");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await page.getByLabel("Comment", { exact: true }).fill("And this one?");
  await page.getByLabel("Comment", { exact: true }).press("Enter");

  await page.getByLabel("Message").fill("Please fix both.");
  await page.getByRole("button", { name: /^(Send|Queue)$/ }).click();

  await expect.poll(() => sent.length).toBe(1);
  expect(sent[0]).toBe(
    "> drops the last token\n\nIs this the off-by-one?\n\n> Second reply\n\nAnd this one?\n\nPlease fix both.",
  );
  // A successful send clears the list and the highlights.
  await expect(list).toHaveCount(0);
  expect([0, -1]).toContain(await highlighted(page));
});

test("Escape cancels the input, and comments alone can be sent", async ({ page, daemon }) => {
  const sent: string[] = [];
  conversation(daemon, sent);
  await page.goto("/");
  await expect(page.locator(assistant).first()).toBeVisible();

  await select(page, assistant, "It never reads past the delimiter.");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await page.getByLabel("Comment", { exact: true }).fill("never mind");
  await page.getByLabel("Comment", { exact: true }).press("Escape");
  await expect(page.getByLabel("Comment", { exact: true })).toHaveCount(0);
  await expect(page.getByRole("list", { name: "Pending comments" })).toHaveCount(0);
  expect([0, -1]).toContain(await highlighted(page));

  await select(page, assistant, "It never reads past the delimiter.");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await page.getByLabel("Comment", { exact: true }).fill("Why?");
  await page.getByLabel("Comment", { exact: true }).press("Enter");
  // The composer is empty, and the send button is on.
  await page.getByRole("button", { name: /^(Send|Queue)$/ }).click();
  await expect.poll(() => sent.length).toBe(1);
  expect(sent[0]).toBe("> It never reads past the delimiter.\n\nWhy?");
});

test("a failed send keeps the comments", async ({ page, daemon }) => {
  const sent: string[] = [];
  const fail = { on: true };
  conversation(daemon, sent, fail);
  await page.goto("/");
  await expect(page.locator(assistant).first()).toBeVisible();

  await select(page, assistant, "drops the last token");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await page.getByLabel("Comment", { exact: true }).fill("Why?");
  await page.getByLabel("Comment", { exact: true }).press("Enter");
  await page.getByRole("button", { name: /^(Send|Queue)$/ }).click();
  await expect.poll(() => daemon.calls.filter((call) => call.method === "session.send").length).toBe(1);
  await expect(page.getByRole("list", { name: "Pending comments" }).getByRole("listitem")).toHaveCount(1);

  // Once the daemon accepts, the same comments go and clear.
  fail.on = false;
  await page.getByRole("button", { name: /^(Send|Queue)$/ }).click();
  await expect.poll(() => sent.length).toBe(1);
  expect(sent[0]).toBe("> drops the last token\n\nWhy?");
  await expect(page.getByRole("list", { name: "Pending comments" })).toHaveCount(0);
});

// #853: on a slow machine the selection came in the moment the message appeared, before the layer
// listened for selection changes, and the button never showed.
test("a selection made the moment the message appears is offered for comment", async ({ page, daemon }) => {
  conversation(daemon, []);
  // Selects in the same task that adds the message: before any effect of that render has run.
  await page.addInitScript(() => {
    const watcher = new MutationObserver(() => {
      for (const root of document.querySelectorAll(".message.assistant")) {
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          const at = node.textContent!.indexOf("drops the last token");
          if (at < 0) continue;
          // Put the actual selected text below the viewport, independent of follow-scroll.
          const paragraph = node.parentElement;
          if (!paragraph) continue;
          paragraph.style.position = "fixed";
          paragraph.style.top = "calc(100vh + 24px)";
          watcher.disconnect();
          const range = document.createRange();
          range.setStart(node, at);
          range.setEnd(node, at + "drops the last token".length);
          const selection = window.getSelection()!;
          selection.removeAllRanges();
          selection.addRange(range);
          document.documentElement.setAttribute("data-selected-early", "");
          return;
        }
      }
    });
    watcher.observe(document, { childList: true, subtree: true });
  });
  await page.goto("/");
  await expect(page.locator("html")).toHaveAttribute("data-selected-early", "");
  await expect.poll(() => page.evaluate(() => {
    const selection = window.getSelection();
    if (!selection?.rangeCount) return false;
    return selection.getRangeAt(0).getBoundingClientRect().top >= window.innerHeight;
  })).toBe(true);
  const button = page.getByRole("button", { name: "Comment", exact: true });
  await expect(button).toBeInViewport({ ratio: 1 });
  await button.click();
  const input = page.getByLabel("Comment", { exact: true });
  await expect(input).toBeFocused();
  const popup = page.getByRole("group", { name: "Comment on selection" });
  await expect(popup).toBeInViewport({ ratio: 1 });
  await input.fill("Check the delimiter.");
  const viewport = page.viewportSize();
  if (!viewport) throw new Error("the test needs a desktop viewport");
  await page.setViewportSize({ ...viewport, height: viewport.height - 128 });
  await expect(popup).toBeInViewport({ ratio: 1 });
  await expect(input).toBeFocused();
  await input.press("Enter");
  const list = page.getByRole("list", { name: "Pending comments" });
  await expect(list).toContainText("drops the last token");
  await expect(list).toContainText("Check the delimiter.");
});

test("layout editing suspends a comment draft until the Session pane is available again", async ({ page, daemon }) => {
  conversation(daemon, []);
  await page.goto("/");
  await expect(page.locator(assistant).first()).toBeVisible();
  const body = page.locator('[data-panel="session"] > .panel-body');
  // Attempt a queued submit when editing adds inert, before the portal's observer handles it.
  await body.evaluate((owner) => {
    const observer = new MutationObserver(() => {
      if (!owner.hasAttribute("inert")) return;
      observer.disconnect();
      const form = document.querySelector<HTMLFormElement>('form[aria-label="Comment on selection"]');
      if (!form) return;
      form.addEventListener("submit", () => owner.setAttribute("data-comment-submit-attempted", ""), { once: true });
      form.requestSubmit();
    });
    observer.observe(owner, { attributes: true, attributeFilter: ["inert"] });
  });

  await select(page, assistant, "drops the last token");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  const input = page.getByLabel("Comment", { exact: true });
  await expect(input).toBeFocused();
  await input.fill("Keep this draft.");
  await page.getByRole("banner").getByRole("button", { name: "Edit layout" }).click();

  await expect(body).toHaveAttribute("inert", "");
  await expect(body).toHaveAttribute("data-comment-submit-attempted", "");
  await expect(input).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Comment", exact: true })).toHaveCount(0);

  await page.getByRole("region", { name: "Layout editor" }).getByRole("button", { name: "Done", exact: true }).click();
  const list = page.getByRole("list", { name: "Pending comments" });
  await expect(list).toHaveCount(0);
  await expect(input).toHaveValue("Keep this draft.");
  await expect(input).not.toBeFocused();
  await input.press("Enter");
  await expect(list.getByRole("listitem")).toHaveCount(1);
  await expect(list).toContainText("drops the last token");
  await expect(list).toContainText("Keep this draft.");
});

test("no Comment button for a user message, tool output, or a selection across messages", async ({ page, daemon }) => {
  conversation(daemon, []);
  await page.goto("/");
  await expect(page.locator(assistant).first()).toBeVisible();
  const button = page.getByRole("button", { name: "Comment", exact: true });

  await select(page, ".message.user", "What is wrong");
  await expect(button).toHaveCount(0);

  // A tool call's line is not an assistant message either.
  await select(page, ".conversation", "src/parser.rs");
  await expect(button).toHaveCount(0);

  await page.evaluate(() => {
    const first = document.querySelectorAll(".message.assistant")[0];
    const second = document.querySelectorAll(".message.assistant")[1];
    const range = document.createRange();
    range.setStart(first.querySelector("p, pre")!.firstChild!, 4);
    range.setEnd(second.querySelector("p, pre")!.firstChild!, 6);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
  });
  await expect(button).toHaveCount(0);

  // The positive control: inside one assistant message the button is there.
  await select(page, assistant, "Second reply");
  await expect(button).toBeVisible();
});

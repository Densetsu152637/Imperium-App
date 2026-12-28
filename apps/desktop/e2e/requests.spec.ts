// The requests above the composer: the count follows the daemon, and each change works by
// keyboard, is announced, keeps focus in the list and fits a narrow window.

import type { SessionRequest, SessionRequestUpdateParams } from "@imperium/protocol";

import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

test("five requests are counted, listed and settled by keyboard", async ({ page, daemon }) => {
  let items: SessionRequest[] = ["one", "two", "three", "four", "five"].map((words, at) => ({
    id: `r${at + 1}`, state: "new", words: `point ${words}`, created_ms: 1, updated_ms: 1,
  }));
  daemon.on("session.requests", () => ({ session_id: "s1", items }));
  daemon.on("session.request_update", (raw) => {
    const change = raw as SessionRequestUpdateParams;
    const state = { done: "done", drop: "dropped", reopen: "new" } as const;
    if (change.action === "add") {
      items = [...items, { id: "r6", state: "new", words: change.words ?? "", created_ms: 2, updated_ms: 2 }];
    } else {
      items = items.map((item) =>
        item.id !== change.id
          ? item
          : change.action === "edit"
            ? { ...item, words: change.words ?? item.words }
            : { ...item, state: state[change.action as keyof typeof state] },
      );
    }
    return { session_id: "s1", items };
  });
  await page.setViewportSize({ width: 400, height: 800 });
  await openApp(page);
  const requests = panel(page, "Session").getByRole("region", { name: "Requests" });
  const line = requests.getByRole("button", { name: "Requests 0 of 5 done" });
  await expect(line).toHaveAttribute("aria-expanded", "false");
  await line.press("Enter");
  await expect(requests.getByRole("listitem")).toHaveCount(5);
  const row = (words: string) => requests.getByRole("listitem").filter({ hasText: words });

  await row("point one").getByRole("button", { name: "Mark request done" }).press("Enter");
  await expect(requests.getByRole("status")).toHaveText("Marked done: point one");
  await expect(requests.getByRole("button", { name: "Requests 1 of 5 done" })).toBeVisible();
  await row("point one").getByRole("button", { name: "Reopen request" }).press("Enter");
  await expect(requests.getByRole("status")).toHaveText("Reopened: point one");

  await row("point two").getByRole("button", { name: "Drop request" }).press("Enter");
  await expect(row("point three").getByRole("button", { name: "Mark request done" })).toBeFocused();
  await expect(requests.getByRole("listitem")).toHaveCount(4);

  await row("point three").getByRole("button", { name: "Change the request's words" }).press("Enter");
  const words = requests.getByRole("textbox", { name: "Change the words of the request" });
  await words.fill("point three, again");
  await words.press("Enter");
  await expect(row("point three, again").getByRole("button", { name: "Mark request done" })).toBeFocused();
  await expect(requests.getByRole("status")).toHaveText("Changed: point three, again");

  const add = requests.getByRole("textbox", { name: "Add a request" });
  await add.fill("point six");
  await add.press("Enter");
  await expect(row("point six")).toBeVisible();

  // The agent settles one: the count follows without a change of the user's.
  items = items.map((item) => (item.id === "r3" ? { ...item, state: "done", note: "tested" } : item));
  daemon.notify("session.requests_changed", { session_id: "s1", items });
  await expect(requests.getByRole("button", { name: "Requests 1 of 5 done" })).toBeVisible();
  await expect(row("point three, again")).toContainText("Done: tested");
  expect(await requests.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
});

test("a session row names its open requests", async ({ page, daemon }) => {
  await openApp(page);
  const row = page.locator('[data-session-row="s1"]');
  await expect(row).toBeVisible();
  await expect(row).not.toContainText("open");
  const items: SessionRequest[] = ["a", "b"].map((words, at) => ({ id: `r${at + 1}`, state: "new", words, created_ms: 1, updated_ms: 1 }));

  daemon.notify("session.requests_changed", { session_id: "s1", items });
  await expect(row).toContainText("2 open");

  daemon.notify("session.requests_changed", { session_id: "s1", items: items.map((item) => ({ ...item, state: "done" })) });
  await expect(row).not.toContainText("open");
});

import { fakeSession } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

test("busy branch merge explains the wait on focus and ignores activation until the turn ends", async ({ page, daemon }) => {
  daemon.sessions = [
    {
      ...fakeSession("s1", "Parser branch"),
      branched_from: { session_id: "s2", at: 0 },
      worktrees: [{ folder: "/work/demo", path: "/work/demo-branch", branch: "parser", repo: "/work/demo" }],
    },
    fakeSession("s2", "Source session"),
  ];
  const live = daemon.live("s1");
  daemon.on("session.merge", () => ({ merged: false, repos: [], archived: false }));
  await openApp(page);

  const session = panel(page, "Session");
  const merge = session.getByRole("button", { name: "Merge into source…", exact: true });
  const dialog = page.getByRole("dialog", { name: "Merge branch" });
  await expect(session.getByRole("heading", { name: "Parser branch" })).toBeVisible();
  await messageBox(page).fill("Check the parser");
  await session.getByRole("button", { name: "Send", exact: true }).click();
  await expect(merge).toHaveAttribute("aria-disabled", "true");

  await session.getByRole("button", { name: "Open it", exact: true }).focus();
  await page.keyboard.press("Tab");
  await expect(merge).toBeFocused();
  const reason = "Wait for the current turn to finish before merging.";
  await expect(merge).toHaveAccessibleDescription(reason);
  await expect(page.getByRole("tooltip").filter({ hasText: reason })).toBeVisible();

  await page.keyboard.press("Enter");
  await expect(dialog).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect(dialog).toHaveCount(0);
  // Send a pointer click even though Playwright's actionability check sees aria-disabled.
  await merge.click({ force: true });
  await expect(dialog).toHaveCount(0);
  expect(daemon.called("session.merge")).toEqual([]);

  live.end();
  await expect(merge).toBeEnabled();
  await merge.press("Enter");
  await expect(dialog).toBeVisible();
  await expect.poll(() => daemon.called("session.merge")).toEqual([
    { session_id: "s1", dry_run: true, archive_branch: false },
  ]);
});

// The work panels' journeys: J9 (Review) and J11 (Local models).

import { MODEL_TABLE, fakeLocalModels, fakeReview, localModel } from "../fake-data.ts";
import { expect } from "../fixtures.ts";
import { openApp, panel, type Journey } from "./journey.ts";

/** J9. Review: change the Since checkpoint, accept one hunk, reject one file, commit, open a pull request. End: the PR card is bound. */
export const J9: Journey = {
  id: "J9",
  title: "review: since, accept a hunk, reject a file, commit, pull request",
  async run({ page, daemon }) {
    const done = fakeReview(daemon, "s1");
    const live = daemon.live("s1");
    await openApp(page);
    const review = panel(page, "Review");
    const files = review.getByRole("list", { name: "Changed files" });
    await expect(files.getByRole("listitem")).toHaveCount(2);

    // Since: review from the second checkpoint on.
    const since = review.getByRole("combobox", { name: "Review changes since this checkpoint" });
    await since.click();
    await page.getByRole("listbox", { name: "Review changes since this checkpoint" }).getByRole("option", { name: /^#2/ }).click();
    await expect(since).toHaveText(/#2/);
    await expect.poll(() => done.since.at(-1)).toBe(2);

    // A file's row folds its changes with one button; Accept and Reject sit beside it, not inside it.
    const parser = files.getByRole("listitem").filter({ hasText: "src/parser.rs" });
    const fold = parser.getByRole("button", { name: /src\/parser\.rs/ });
    await expect(fold).toHaveAttribute("aria-expanded", "true");
    await expect(fold.getByRole("button")).toHaveCount(0);
    await expect(parser.getByRole("button", { name: "Accept this file" })).toBeVisible();
    // Drawn at rest, with the pointer away from the row: `toBeVisible` also passes at opacity 0.
    await page.mouse.move(0, 0);
    for (const name of ["Accept this file", "Reject this file"]) {
      await expect.poll(() => parser.getByRole("button", { name }).evaluate((button) => getComputedStyle(button).opacity)).toBe("1");
    }
    await fold.click();
    await expect(fold).toHaveAttribute("aria-expanded", "false");
    await expect(parser.getByRole("button", { name: "Accept this change" })).toHaveCount(0);
    await fold.click();

    // Accept one change of the first file: it leaves the list, the file's other change stays. The
    // reason line above the files holds its height while empty, so the first row stays where it was.
    await expect(parser.getByRole("button", { name: "Accept this change" })).toHaveCount(2);
    const reason = review.locator("p.review-reason").first();
    await expect(reason).toHaveText("");
    expect((await reason.boundingBox())?.height ?? 0).toBeGreaterThan(0);
    // Measured from the reason line, so a scroll of the pane does not count as a move.
    const rowOffset = async () => Math.round(((await fold.boundingBox())?.y ?? NaN) - ((await reason.boundingBox())?.y ?? NaN));
    const before = await rowOffset();
    await parser.getByRole("button", { name: "Accept this change" }).first().click();
    await expect(parser.getByRole("button", { name: "Accept this change" })).toHaveCount(1);
    await expect(reason).toHaveText("");
    expect(await rowOffset()).toBe(before);
    await expect(parser.getByText("let last = tokens.len();")).toHaveCount(0);

    // The session's own turn: its reason is the longest and wraps in a side column. The line holds
    // its lines, so the rows stay where they were when the turn starts and when it ends.
    live.begin("Keep going");
    await expect(reason).toHaveText(/^The session is working/);
    await expect(parser.getByRole("button", { name: "Accept this file" })).toBeDisabled();
    expect(await rowOffset()).toBe(before);
    live.end();
    await expect(reason).toHaveText("");
    await expect(parser.getByRole("button", { name: "Accept this file" })).toBeEnabled();
    expect(await rowOffset()).toBe(before);

    // Reject the second file whole.
    await files.getByRole("listitem").filter({ hasText: "notes/scratch.md" }).getByRole("button", { name: "Reject this file" }).click();
    await expect(files.getByRole("listitem")).toHaveCount(1);
    expect(daemon.called<{ hunk: string; action: string }>("session.review_hunk").map((call) => [call.hunk, call.action])).toEqual([
      ["h1", "accept"],
      ["file:f2", "reject"],
    ]);

    // Commit: asked first, done once confirmed.
    const message = review.getByRole("textbox", { name: "Commit message" });
    await expect(message).toHaveValue("Fix the off-by-one in the parser");
    await review.getByRole("button", { name: "Commit", exact: true }).click();
    const confirm = review.getByRole("alertdialog", { name: "Confirm" });
    await expect(confirm).toContainText("Commit 1 file to demo?");
    await confirm.getByRole("button", { name: "Commit", exact: true }).click();
    await expect(review.getByText("Committed 1 file as c0ffee0123.")).toBeVisible();
    expect(done.committed).toEqual(["Fix the off-by-one in the parser"]);

    // Pull request: the same, and the session's card is bound to it.
    await review.getByRole("button", { name: "Open pull request" }).click();
    await expect(confirm).toContainText("Push the branch and open a pull request?");
    await confirm.getByRole("button", { name: "Open", exact: true }).click();
    await expect(review.getByText("Opened https://github.com/imperium/demo/pull/7")).toBeVisible();
    const card = panel(page, "Session").getByRole("region", { name: "Pull request" });
    await expect(card).toContainText("#7");
    await expect(card.getByRole("list", { name: "Status" })).toBeVisible();
    await expect(panel(page, "Session").getByRole("button", { name: "Bind a pull request" })).toHaveCount(0);
    expect(done.opened).toBe(true);
  },
};

/** The narrowest a side column gets (docs/22, Column minimums). */
const SIDE_MIN = 280;

/**
 * J11. Local models: turn them on, install the runtime (approve), download a model, test it.
 * End: the model shows *Loaded*.
 *
 * It starts from the Models panel at a side column's minimum width, where Local models is a
 * summary with one primary action that opens the wide page.
 *
 * Written against the Local models window as it is on `experimental`; the model-browser redesign
 * (PR #487) may move these steps, and the journey follows it when it lands.
 */
export const J11: Journey = {
  id: "J11",
  title: "local models: turn on, install the runtime, download, test",
  async run({ page, daemon }) {
    const local = fakeLocalModels(daemon);
    let receivedPausedListing = () => {};
    const pausedListing = new Promise<void>((resolve) => { receivedPausedListing = resolve; });
    page.on("websocket", (socket) => {
      socket.on("framereceived", ({ payload }) => {
        if (payload.toString().includes("older paused listing")) receivedPausedListing();
      });
    });
    // With a model table the panel also has its filter, under the summary.
    daemon.models = MODEL_TABLE;
    await openApp(page);

    // In a 280 px column: the state in words, one action, nothing past the panel's edge.
    const side = panel(page, "Models");
    await side.evaluate((element, width) => {
      element.style.maxWidth = `${width}px`;
    }, SIDE_MIN);
    const summary = side.getByRole("region", { name: "Local models" });
    await expect(summary).toContainText("off");
    await expect(summary).toContainText("No models found yet");
    await expect(summary.getByRole("button")).toHaveCount(1);
    const open = summary.getByRole("button", { name: "Open Local models" });
    await open.scrollIntoViewIfNeeded();
    const column = (await side.boundingBox())!;
    const action = (await open.boundingBox())!;
    expect(column.width).toBeLessThanOrEqual(SIDE_MIN);
    expect(action.x).toBeGreaterThanOrEqual(column.x);
    expect(action.x + action.width).toBeLessThanOrEqual(column.x + column.width);

    // The filter says what it matches as its description, with no tooltip: a click into it must not
    // put anything over the summary's action, so one click on the action still opens the page.
    const filter = side.getByRole("searchbox", { name: "Filter models" });
    await expect(filter).toHaveAccessibleDescription("Matches the id, alias, model, location, tier and tags");
    await filter.click();
    await expect(filter).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    // The action opens the wide page: the dialog, far wider than the column.
    await open.click();
    const models = page.getByRole("dialog", { name: "Models" });
    await expect(models).toBeVisible();
    expect((await models.boundingBox())!.width).toBeGreaterThan(2 * SIDE_MIN);
    await side.evaluate((element) => element.style.removeProperty("max-width"));

    // Off by default: nothing downloads until the switch is on, and a disabled action says why in words.
    const enabled = models.getByRole("switch", { name: "Enabled: local models" });
    await expect(enabled).not.toBeChecked();
    await expect(models.getByRole("button", { name: "List files" })).toBeDisabled();
    const addFolder = models.getByRole("group", { name: "Add a model folder" });
    await expect(addFolder.getByRole("button", { name: "Add folder" })).toBeDisabled();
    await expect(addFolder.getByText("Turn on local models first")).toBeVisible();
    await expect(addFolder.getByRole("button", { name: "Add folder" })).toHaveAccessibleDescription("Turn on local models first");
    await enabled.click();
    await expect(enabled).toBeChecked();
    await expect(addFolder.getByRole("button", { name: "Add folder" })).toBeEnabled();
    await expect(addFolder.getByText("Turn on local models first")).toHaveCount(0);

    // The runtime: what would be downloaded is shown first, and only the yes starts it.
    const runtime = models.getByRole("region", { name: "llama.cpp runtime" });
    await expect(runtime.getByText("not ready")).toBeVisible();
    await runtime.getByRole("button", { name: /^Download llama\.cpp/ }).click();
    const confirm = runtime.getByRole("group", { name: "Confirm download" });
    await expect(confirm).toContainText("llama.cpp b6000");
    expect(daemon.called("runtime.install")).toEqual([]);
    await confirm.getByRole("button", { name: "Download and install" }).click();
    await expect(runtime.getByText("ready", { exact: true })).toBeVisible();
    expect(daemon.called("runtime.install")).toEqual([{ release: "b6000" }]);

    // A model from Hugging Face.
    const download = models.getByRole("region", { name: "Download from Hugging Face" });
    await download.getByRole("textbox", { name: "Repository" }).fill("house/tiny-GGUF");
    await download.getByRole("button", { name: "List files" }).click();
    await expect(download.getByRole("combobox", { name: "Quantisation" })).toHaveText(/Q4_K_M/);
    await download.getByRole("button", { name: "Download", exact: true }).click();
    const row = models.getByRole("row", { name: /^tiny-q4 / });
    await expect(row).toBeVisible();
    await expect(row).not.toContainText("loaded");

    // Test loads it and sends one prompt; the model stays loaded.
    await row.getByRole("button", { name: "Test", exact: true }).click();
    await expect(row).toContainText(/loaded · 0\/1 busy/);
    await expect(row.getByRole("button", { name: "Unload" })).toBeVisible();
    expect(local.models.map((model) => [model.id, model.loaded])).toEqual([["tiny-q4", true]]);

    // A crash pauses automatic loads. A retry from another client is reflected in this dialog.
    const recovery = "The server reported graphics device loss. Use Test to retry.";
    local.models = [{ ...localModel("tiny-q4", false), recovery }];
    daemon.notify("model.residency", { action: "unload", reason: "crashed", model_id: "tiny-q4", ok: true, bytes: 0, seconds: 0 });
    await expect(models.getByText(recovery, { exact: true })).toBeVisible();
    await expect(row.getByRole("button", { name: "Test", exact: true })).toBeEnabled();
    const olderRecovery = "older paused listing";
    local.models = [{ ...localModel("tiny-q4", false), recovery: olderRecovery }];
    const delayed = local.holdNextListing();
    daemon.notify("model.residency", { action: "pause", reason: "crashed", model_id: "tiny-q4", ok: true, bytes: 0, seconds: 0 });
    await delayed.started;
    local.models = [localModel("tiny-q4", true)];
    daemon.notify("model.residency", { action: "load", reason: "request", model_id: "tiny-q4", ok: true, bytes: 512, seconds: 0 });
    await expect(models.getByText(recovery, { exact: true })).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Unload" })).toBeVisible();

    // The old reply arrives after the remote retry has already been drawn.
    delayed.release();
    await pausedListing;
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await expect(models.getByText(olderRecovery, { exact: true })).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Unload" })).toBeVisible();
  },
};

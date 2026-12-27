// The `browser-takeover` scenario: the live pane's frames are drawn, a click on one takes the
// browser over, and *Give back to agent* restores it. That the agent's calls are refused while
// the user drives is the daemon's doing, and is tested there (crates/imperium-web).
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

// Two different one-pixel pictures.
const STILL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const LIVE = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhWpA5QAAAABJRU5ErkJggg==";

test.use({
  store: {
    layout: {
      arrangement: [
        { id: "left", panels: ["project-list"] },
        { id: "main", panels: ["session"] },
        { id: "right", panels: ["browser"] },
      ],
      environment: "env-demo",
      session: "s1",
    },
  },
});

test("browser-takeover", async ({ page, daemon, native }) => {
  const shows: boolean[] = [];
  native.on("browser_pane", (args) => {
    shows.push(Boolean(args.show));
    return { frame: LIVE };
  });
  native.on("browser_control", (args) => {
    daemon.emit("s1", { type: "browser_control", user: Boolean(args.user) });
    return { view: null };
  });
  await openApp(page);
  daemon.emit("s1", {
    type: "browser_view",
    url: "https://example.com/",
    title: "Example",
    screenshot: STILL,
    tab: "1",
    tabs: [{ id: "1", url: "https://example.com/", title: "Example", active: true }],
  });
  const browser = panel(page, "Browser");
  const picture = browser.getByRole("img", { name: "Screenshot of Example" });
  await expect(picture).toHaveAttribute("src", `data:image/jpeg;base64,${LIVE}`);
  expect(shows).toContain(true);

  await picture.click();
  await expect(browser.getByRole("button", { name: "Give back to agent" })).toBeVisible();
  await browser.getByRole("button", { name: "Give back to agent" }).click();
  await expect(browser.getByRole("button", { name: "Take over" })).toBeVisible();
});

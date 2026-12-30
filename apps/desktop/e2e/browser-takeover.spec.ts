// The `browser-takeover` scenario: the live pane's frames are drawn, a click on one takes the
// browser over, and *Give back to agent* restores it. That the agent's calls are refused while
// the user drives is the daemon's doing, and is tested there (crates/imperium-web).
import { expectAccessible } from "./a11y.ts";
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

test("cookie-import is usable by keyboard and named for assistive technology", async ({ page, native }) => {
  const imports: unknown[] = [];
  native.on("browser_pane", () => ({}));
  native.on("browser_cookie_sources", (args) => {
    const look = args.look as { site?: string; source?: string };
    const preview = { id: "p1", site: "example.com", source: "0:Default", count: 2, skipped: { app_bound: 1 }, target: "shared" };
    return {
      target: "shared",
      sources: [{ id: "0:Default", browser: "Chrome", name: "Work" }],
      ...(look.source ? { preview } : {}),
    };
  });
  native.on("browser_cookie_import", (args) => {
    imports.push(args.confirmed);
    return { site: "example.com", imported: 2, skipped: {}, target: "shared" };
  });
  await openApp(page);
  const browser = panel(page, "Browser");
  await browser.getByText("Cookies", { exact: true }).press("Enter");
  await browser.getByRole("button", { name: "Import from another browser…" }).press("Enter");

  const dialog = page.getByRole("dialog", { name: "Import cookies" });
  await dialog.getByRole("radio", { name: "Chrome: Work" }).press("Space");
  await dialog.getByRole("textbox", { name: "Site" }).fill("example.com");
  await dialog.getByRole("textbox", { name: "Site" }).press("Enter");
  await expect(dialog.getByText("Chrome protects cookies for example.com")).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: /own profile/ })).toBeVisible();
  await expectAccessible(page, "cookie-import");
  expect(imports).toEqual([]);

  await dialog.getByRole("button", { name: "Import 2 cookies" }).press("Enter");
  await expect(dialog.getByText("Imported 2 cookies for example.com.")).toBeVisible();
  expect(imports).toEqual([{ preview: "p1", site: "example.com", source: "0:Default", count: 2, own: false }]);
});

// J20 (PROFILE-PICK): a new session on a Ratio profile, by keyboard. Open the picker, choose
// Emperor, start the session, see Emperor active, and still see it once the session is reopened.

import { fakeHarnesses } from "../fake-harnesses.ts";
import { expect } from "../fixtures.ts";
import { openApp, panel, type Journey } from "./journey.ts";

/** J20. New session on a profile: open the picker, choose Emperor, start. End: Emperor is active, also after reopening. */
export const J20: Journey = {
  id: "J20",
  title: "new session on a Ratio profile: pick Emperor, start, see it active",
  async run({ page, daemon }) {
    fakeHarnesses(daemon);
    // The fake daemon names the next session after the one it has; live, its first message shows.
    daemon.live("s2");
    await openApp(page);

    await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
    const session = panel(page, "Session");
    const picker = session.getByRole("combobox", { name: "Profile", exact: true });
    // It starts on the user's default (`harness.select`, native here).
    await expect(picker).toHaveText(/Native/);

    // By keyboard: open the list, which offers only what can run a session.
    await picker.focus();
    await page.keyboard.press("Enter");
    const list = page.getByRole("listbox", { name: "Profile", exact: true });
    await expect(list.getByRole("option")).toHaveText([/^Native/, /^Consul/, /^Emperor/]);
    for (const absent of ["Aedile", "Apparitor", "Quaestor"]) await expect(list.getByRole("option", { name: new RegExp(absent) })).toHaveCount(0);
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    await expect(list).toHaveCount(0);
    await expect(picker).toBeFocused();
    await expect(picker).toHaveText(/Emperor/);

    await session.getByLabel("First message").fill("Plan the parser rewrite");
    await session.getByRole("button", { name: "Start session" }).click();
    await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo", profile: "emperor" }]);
    // The pick was for this session: the setting is untouched.
    expect(daemon.called("config.set")).toEqual([]);

    // Beside the model under the message box.
    const active = session.getByText("Emperor profile");
    await expect(active).toBeVisible();

    // Reopened (another session, then this one again): the daemon's record still names Emperor.
    const sessions = panel(page, "Projects");
    // A row's button is named by its status and title ("Idle Fix the parser ..."); its menu is "More for ...".
    const row = (title: string) => sessions.getByRole("button", { name: new RegExp(`^(?!More for).*${title}`) });
    await row("Fix the parser").click();
    await expect(session.getByRole("heading", { name: "Fix the parser" })).toBeVisible();
    await expect(active).toHaveCount(0);
    await row("Plan the parser rewrite").click();
    await expect(active).toBeVisible();
  },
};
